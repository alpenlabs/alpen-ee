//! Reth node bootstrap and mode dispatch.
//!
//! [`launch`] resolves the resources every node needs — health check server,
//! database and storage, the OL client, and the OL tracker — then dispatches
//! on [`NodeMode`] to the path for the configured mode: [`crate::full_node`],
//! or the `sequencer` module in a build with that feature. Each of those owns
//! its reth builder chain end to end.
//!
//! The builder chain isn't shared because reth's builder changes generic type
//! at `.node(...)`, so a helper taking or returning it would have to name
//! those deeply generic types. Everything that runs *after* launch is shared
//! instead, via [`LaunchedNode`] and [`NodeBootstrap::run_until_exit`], both
//! of which take the node's handles individually.

use std::{
    future::Future,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use alpen_common::{BlockNumHash, ConsensusHeads};
use alpen_engine_reth::{create_engine_control_task, AlpenRethExecEngine};
use alpen_genesis::ensure_genesis_ee_account_state;
use alpen_ol_api::{chain_status_checked, OLClient};
use alpen_ol_client::{DummyOLClient, OLClientKind, RpcOLClient};
use alpen_ol_tracker::{init_ol_tracker_state, OLTrackerError};
use alpen_params::AlpenParams;
#[cfg(feature = "sequencer")]
use alpen_proof_acct::EeAcctProgram;
use alpen_reth_node::{AlpenEngineTypes, AlpenGossipEvent};
use alpen_rpc_server::{
    get_or_create_jwt_secret, start_authenticated_rpc_server, AdminRpcServer, AlpenAdminRpcServer,
    CanonicalChainSlot, RpcBlockProductionControl,
};
use alpen_storage_store::{open_stores, NodeDbMdbx, NodeStorage};
use eyre::Context;
use jsonrpsee::server::ServerHandle;
use reth_chainspec::ChainSpec;
use reth_ethereum_primitives::EthPrimitives;
use reth_node_builder::{
    ConsensusEngineHandle, NodeBuilder, NodeTypes, NodeTypesWithDB, WithLaunchContext,
};
use reth_provider::{
    providers::{BlockchainProvider, ProviderNodeTypes},
    CanonStateSubscriptions,
};
use reth_tasks::TaskExecutor;
use strata_common::healthz::{start_health_check_server, HealthCheckState};
use strata_identifiers::{EpochCommitment, OLBlockId};
use tokio::{
    runtime::Handle,
    sync::{mpsc, watch},
    time::sleep,
};
use tracing::{info, info_span, warn, Instrument};

#[cfg(feature = "sequencer")]
use crate::{args::sequencer_privkey_from_env, sequencer};
use crate::{
    args::{ol_submit_bearer_token_from_env, AdditionalConfig},
    config::{AdminRpcConfig, AlpenClientConfig, NodeMode, OlSource},
    full_node,
    gossip::{create_gossip_task, GossipConfig},
    service_executor::ServiceExecutor,
    services,
};

/// First delay between retries while waiting for the OL endpoint to catch up
/// with the persisted EE state at startup.
const OL_CATCHUP_INITIAL_BACKOFF: Duration = Duration::from_secs(1);

/// Upper bound on the startup OL catch-up retry delay. The delay doubles on
/// each retry until it reaches this value.
const OL_CATCHUP_MAX_BACKOFF: Duration = Duration::from_secs(30);

pub(crate) async fn launch(
    builder: WithLaunchContext<NodeBuilder<reth_db::DatabaseEnv, ChainSpec>>,
    ext: AdditionalConfig,
) -> eyre::Result<()> {
    let alpen_config = ext.alpen_config.clone();
    let params = ext.alpen_params.clone();

    // `params` is safe to log in full: it's public consensus data (account
    // id, bridge params, chain spec), not secrets. `alpen_config` isn't —
    // `NodeMode::Sequencer` carries `bitcoind: BitcoindConfig`, whose
    // `rpc_password` has a plain derived `Debug` with no redaction — so we
    // only pull out the one field worth a human glancing at logs.
    info!(
        target: "alpen-client", component = "alpen",
        ?params,
        sequencer = !matches!(alpen_config.mode, NodeMode::FullNode(_)),
        "Starting EE Node",
    );

    // NOTE: ATM we reuse `SEQUENCER_PRIVATE_KEY` for both gossip package
    // signing and EE DA reveal tapscript signing. That is operationally
    // convenient for now, but it couples network identity with Bitcoin DA
    // spend authority. Should we split this into a dedicated DA reveal
    // signing key/config?
    //
    // Resolve the sequencer identity before bootstrap connects to OL, opens
    // MDBX, initializes genesis state, or starts the OL tracker. A missing or
    // malformed key is a configuration error and must not perform stateful
    // startup work first.
    #[cfg(feature = "sequencer")]
    let sequencer_privkey = match &alpen_config.mode {
        NodeMode::FullNode(_) => None,
        NodeMode::Sequencer(_) => Some(sequencer_privkey_from_env()?),
    };

    let common = bootstrap_node(&builder, &alpen_config, &params).await?;

    match &alpen_config.mode {
        NodeMode::FullNode(full_node_config) => {
            full_node::run(builder, common, full_node_config).await
        }
        #[cfg(feature = "sequencer")]
        NodeMode::Sequencer(sequencer_mode) => {
            let privkey = sequencer_privkey
                .expect("sequencer key was resolved before bootstrap for sequencer mode");
            sequencer::run(builder, common, sequencer_mode, privkey).await
        }
    }
}

/// Resources every node holds once bootstrap is done, whatever its mode.
pub(crate) struct NodeBootstrap {
    health_check_state: HealthCheckState,
    /// Kept alive for the node's lifetime: dropping it closes the watch
    /// channel the health server's accept loop stops on.
    _health_check_handle: ServerHandle,
    /// Kept alive for the node's lifetime: dropping it stops the admin RPC
    /// server. `None` when `[admin_rpc]` is not configured.
    _admin_rpc_handle: Option<ServerHandle>,
    /// The admin RPC's canonical-chain lookup; the mode fills it with reth's
    /// provider once the node is launched.
    pub(crate) canonical_chain: Arc<CanonicalChainSlot>,
    pub(crate) params: Arc<AlpenParams>,
    pub(crate) storage: Arc<NodeStorage>,
    /// Kept as the handle (not pre-extracted watchers) so each mode pulls
    /// exactly the watchers it needs, where it needs them — a full node
    /// never reads `ol_status_watcher` at all, for instance.
    pub(crate) ol_tracker: services::ol_tracker::OLTrackerHandle,
    /// The node environment's database and the MDBX directory, for the
    /// store sampler that publishes row counts and data-file sizes.
    pub(crate) node_db: Arc<NodeDbMdbx>,
    pub(crate) mdbx_dir: PathBuf,
    #[cfg(feature = "sequencer")]
    pub(crate) sequencer: sequencer::BootstrapResources,
}

impl NodeBootstrap {
    /// Marks the node ready for health checks, then blocks until it exits.
    ///
    /// Takes the exit future as `impl Future` so callers don't have to name
    /// reth's launched-node types. Consumes `self` so the health check server
    /// stays up for exactly as long as the node does.
    pub(crate) async fn run_until_exit(
        self,
        node_exit_future: impl Future<Output = eyre::Result<()>>,
    ) -> eyre::Result<()> {
        self.health_check_state.mark_ready();
        node_exit_future.await
    }
}

async fn bootstrap_node(
    builder: &WithLaunchContext<NodeBuilder<reth_db::DatabaseEnv, ChainSpec>>,
    alpen_config: &AlpenClientConfig,
    params: &Arc<AlpenParams>,
) -> eyre::Result<NodeBootstrap> {
    let service_executor = ServiceExecutor::from_reth(builder.task_executor().clone());
    let (health_check_state, _health_check_handle) = start_health_check(
        &alpen_config.health_check_host,
        alpen_config.health_check_port,
    )
    .await?;

    let datadir = builder.config().datadir().data_dir().to_path_buf();

    // Shared by the admin RPC (writer) and the sequencer's block builder.
    let block_production = Arc::new(RpcBlockProductionControl::default());
    let sequencer = !matches!(alpen_config.mode, NodeMode::FullNode(_));

    // OL client resolution validates the OL config synchronously before its
    // one network call, so a missing/invalid setting also fails here, before
    // the database is touched below.
    let (ol_client, genesis_epoch) = resolve_ol_client(alpen_config, params.as_ref()).await?;

    // --- INITIALIZE STATE ---

    // MDBX locks its directory exclusively, so this is the one place the
    // instance is opened. A sequencer takes its extra databases off the same
    // handle in `sequencer::run`; a full node never creates those trees.
    let db = open_stores(&datadir).context("failed to load alpen database")?;

    let storage: Arc<_> = db
        .node_storage(Handle::current())
        .context("failed to open EE node storage")?
        .into();

    // Admin RPC: JWT-authenticated, on its own port, enabled only when
    // `[admin_rpc]` is configured. Independent of reth's RPC and of the node
    // mode, so it comes up here rather than on either mode-specific path; it
    // reads chunks from the store opened above, and each mode hands it the
    // canonical-chain lookup once reth is launched.
    let canonical_chain = Arc::new(CanonicalChainSlot::new());
    let _admin_rpc_handle = match &alpen_config.admin_rpc {
        Some(admin_rpc_config) => Some(
            start_admin_rpc(
                admin_rpc_config,
                &datadir,
                sequencer.then(|| block_production.clone()),
                storage.clone(),
                canonical_chain.clone(),
            )
            .await?,
        ),
        None => None,
    };

    ensure_genesis_ee_account_state(params.as_ref(), &genesis_epoch, storage.as_ref())
        .instrument(info_span!("ensure_genesis", component = "alpen"))
        .await
        .context("genesis should not fail")?;

    // Keep EE out of service while the replacement OL endpoint is behind the
    // persisted account state. A lagging endpoint is not a request to rewind.
    let mut recovery_floor = None;
    let mut backoff = OL_CATCHUP_INITIAL_BACKOFF;
    let ol_tracker_state = loop {
        let ol_chain_status = chain_status_checked(ol_client.as_ref())
            .instrument(info_span!("chain_status_check", component = "alpen"))
            .await
            .context("cannot fetch OL chain status")?;

        match init_ol_tracker_state(
            ol_chain_status,
            storage.as_ref(),
            alpen_config.ol.epoch_tracking_mode,
        )
        .instrument(info_span!("init_ol_tracker", component = "alpen"))
        .await
        {
            Ok(state) => {
                let finalized = state.get_consensus_heads().finalized_epoch;
                if let Some(stored) = recovery_floor.filter(|&stored| finalized < stored) {
                    // After detecting a lagging endpoint, use the stored epoch
                    // as a conservative upper bound on previous finality.
                    // Only the OL endpoint can actually finalize that epoch.
                    warn!(
                        finalized,
                        stored, "waiting for OL finality before starting EE"
                    );
                } else {
                    break state;
                }
            }
            Err(OLTrackerError::StartupOlBehind { remote, stored }) => {
                recovery_floor = Some(stored);
                warn!(
                    remote,
                    stored, "waiting for OL to catch up before starting EE"
                );
            }
            Err(err) => return Err(err).context("could not initialize OL tracker state"),
        }
        sleep(backoff).await;
        backoff = (backoff * 2).min(OL_CATCHUP_MAX_BACKOFF);
    };

    let ol_tracker = services::ol_tracker::start_ol_tracker_service(
        ol_tracker_state,
        genesis_epoch.epoch(),
        storage.clone(),
        ol_client.clone(),
        alpen_config.ol.epoch_tracking_mode,
        &service_executor,
    )
    .await
    .map_err(|e| eyre::eyre!("failed to start ol tracker service: {e}"))?;

    Ok(NodeBootstrap {
        health_check_state,
        _health_check_handle,
        _admin_rpc_handle,
        canonical_chain,
        params: params.clone(),
        storage,
        ol_tracker,
        node_db: db.node_db(),
        mdbx_dir: db.mdbx_dir().to_path_buf(),
        #[cfg(feature = "sequencer")]
        sequencer: sequencer::BootstrapResources {
            service_executor,
            db,
            ol_client,
            genesis_epoch,
            block_production,
        },
    })
}

/// The handles a launched reth node hands back to Alpen code.
///
/// Grouped into a struct because the launched node's own type is too generic
/// to pass across a function boundary, and because the shared tasks and the
/// sequencer's own startup both want the same set. Every field is read by
/// [`Self::spawn_shared_tasks`], so both modes use all of them.
///
/// The one handle deliberately left out is the payload builder: only the
/// sequencer's payload engine touches it, so it travels as its own argument
/// rather than as a field nothing on the full-node path would read.
pub(crate) struct LaunchedNode<N: NodeTypesWithDB + ProviderNodeTypes> {
    pub(crate) provider: BlockchainProvider<N>,
    pub(crate) task_executor: TaskExecutor,
    pub(crate) beacon_engine_handle: ConsensusEngineHandle<AlpenEngineTypes>,
    /// Both ends are kept rather than deriving the receiver from the sender
    /// on demand: `Sender::subscribe` marks the current value as already
    /// seen, so a head update published between channel creation and a later
    /// `subscribe` would be missed by the batch builder.
    pub(crate) preconf_tx: watch::Sender<BlockNumHash>,
    pub(crate) preconf_rx: watch::Receiver<BlockNumHash>,
}

impl<N> LaunchedNode<N>
where
    N: NodeTypesWithDB + ProviderNodeTypes + NodeTypes<Primitives = EthPrimitives>,
{
    /// Spawns the two tasks every node runs: engine control and gossip.
    pub(crate) fn spawn_shared_tasks(
        &self,
        consensus_watcher: watch::Receiver<ConsensusHeads>,
        gossip_rx: mpsc::UnboundedReceiver<AlpenGossipEvent>,
        gossip_config: GossipConfig,
    ) {
        let engine_control_task = create_engine_control_task(
            self.preconf_rx.clone(),
            consensus_watcher,
            self.provider.clone(),
            AlpenRethExecEngine::new(self.beacon_engine_handle.clone()),
        );

        // Subscribe to canonical state notifications for broadcasting new blocks
        let state_events = self.provider.subscribe_to_canonical_state();

        let gossip_task = create_gossip_task(
            gossip_rx,
            state_events,
            self.preconf_tx.clone(),
            gossip_config,
        );

        self.task_executor.spawn_critical_task(
            "engine_control",
            engine_control_task.instrument(info_span!("engine_control", component = "alpen")),
        );
        self.task_executor.spawn_critical_task(
            "gossip_task",
            gossip_task.instrument(info_span!("gossip_task", component = "alpen")),
        );
    }
}

/// Starts the HTTP health check server.
///
/// Returns both the status handle (for `mark_ready` once the node is up)
/// and the server's [`ServerHandle`]. The `ServerHandle` must be kept alive
/// by the caller for as long as the server should keep running: dropping it
/// closes the watch channel the server's accept loop stops on.
async fn start_health_check(
    health_check_host: &str,
    health_check_port: u16,
) -> eyre::Result<(HealthCheckState, ServerHandle)> {
    let health_check_state = HealthCheckState::new();
    let health_check_addr = format!("{health_check_host}:{health_check_port}");
    let health_check_handle =
        start_health_check_server(health_check_addr.clone(), health_check_state.clone())
            .instrument(info_span!("start_health_check_server", component = "alpen"))
            .await
            .context("failed to start health check server")?;
    info!(target: "alpen-client", component = "alpen", %health_check_addr, "health check server started");

    Ok((health_check_state, health_check_handle))
}

/// Starts the JWT-authenticated admin RPC server.
///
/// Returns the server's [`ServerHandle`], which the caller keeps alive for as
/// long as the server should run: dropping it stops the server. The JWT secret
/// is read from the path [`AdminRpcConfig::jwtsecret_path`] resolves,
/// generating and persisting a new random secret when the file does not exist.
/// `block_production` is `None` on a full node.
async fn start_admin_rpc(
    config: &AdminRpcConfig,
    datadir: &Path,
    block_production: Option<Arc<RpcBlockProductionControl>>,
    chunk_storage: Arc<NodeStorage>,
    canonical_chain: Arc<CanonicalChainSlot>,
) -> eyre::Result<ServerHandle> {
    let jwt_path = config.jwtsecret_path(datadir);
    let secret = get_or_create_jwt_secret(&jwt_path)
        .map_err(|e| eyre::eyre!("failed to load admin RPC JWT secret from {jwt_path:?}: {e}"))?;
    let admin_module = AdminRpcServer::new(
        env!("CARGO_PKG_VERSION"),
        block_production,
        chunk_storage,
        canonical_chain,
    )
    .into_rpc();
    let (admin_addr, admin_handle) = start_authenticated_rpc_server(
        SocketAddr::new(config.host, config.port),
        secret,
        admin_module,
    )
    .instrument(info_span!("start_admin_rpc_server", component = "alpen"))
    .await
    .context("failed to start admin RPC server")?;
    info!(target: "alpen-client", component = "alpen", %admin_addr, jwt_path = %jwt_path.display(), "admin RPC server started");

    Ok(admin_handle)
}

/// Resolves the OL client (dummy or real RPC) and fetches its genesis epoch
/// commitment.
async fn resolve_ol_client(
    alpen_config: &AlpenClientConfig,
    params: &AlpenParams,
) -> eyre::Result<(Arc<OLClientKind>, EpochCommitment)> {
    // Only a sequencer has a submission URL, and only against a real OL node,
    // both settled by `AlpenClientConfig` at config-parse time.
    let submit_url = match &alpen_config.mode {
        NodeMode::FullNode(_) => None,
        #[cfg(feature = "sequencer")]
        NodeMode::Sequencer(seq) => seq.config.ol_submit_url.as_deref(),
    };

    let ol_client = match &alpen_config.ol.source {
        OlSource::Dummy => {
            use strata_identifiers::Buf32;
            use strata_primitives::EpochCommitment;
            let genesis_epoch = EpochCommitment::new(0, 0, OLBlockId::from(Buf32([1; 32])));
            info!(target: "alpen-client", component = "alpen", "Using dummy OL client (no real OL connection)");
            // Only the sequencer path reads the update key, and its value is
            // the account proof program's test key.
            #[cfg(feature = "sequencer")]
            let update_vk = Some(EeAcctProgram::test_predicate_key());
            #[cfg(not(feature = "sequencer"))]
            let update_vk = None;
            OLClientKind::Dummy(DummyOLClient::new(genesis_epoch, update_vk))
        }
        OlSource::Rpc { client_url } => {
            // A URL here means this node submits, so it needs the token that
            // authenticates submission. The token is a secret, so it comes
            // from the environment rather than the config file.
            let submit_bearer_token = submit_url
                .is_some()
                .then(ol_submit_bearer_token_from_env)
                .transpose()?;
            OLClientKind::Rpc(
                RpcOLClient::try_new(
                    params.strata_exec_account_id(),
                    client_url,
                    submit_url,
                    submit_bearer_token.as_deref(),
                )
                .map_err(|e| eyre::eyre!("failed to create OL client: {e}"))?,
            )
        }
    };
    let ol_client = Arc::new(ol_client);

    // Fetch the genesis epoch commitment from the OL client once at startup.
    let genesis_epoch = ol_client
        .account_genesis_epoch()
        .instrument(info_span!("account_genesis_epoch", component = "alpen"))
        .await
        .context("failed to fetch account genesis epoch from OL")?;

    Ok((ol_client, genesis_epoch))
}
