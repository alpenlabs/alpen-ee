"""Resolves which EE prover backend a functional test runs against.

Mirrors the sibling ``asm`` repo's ``ASM_PROVER_BACKEND`` convention: the
backend is picked once, from ``EE_PROVER_BACKEND``, matching whatever
``run_tests.sh`` actually built.

- ``native`` (default): the chunk/acct provers sign with a fixed test key
  instead of proving anything.
- ``sp1``: the real guest pair from ``provers/sp1``. Needs a release build --
  SP1 proving is unusably slow in debug.

A backend is resolved for a set of spec versions, and owns the whole mapping
from version to program. Tests that never cross a VK rotation take the
default single-``v3`` set: v3 is what the current source builds, and v0 to v2
are the programs already deployed on live networks. A rotation test takes
``ROTATION_SPEC_VERSIONS`` instead, which starts the chain back on v2 so the
rotation has somewhere to rotate from. The Osaka fork test takes
``OSAKA_ROTATION_SPEC_VERSIONS``, which starts on v0, because v1 is the
version that turns Osaka on. Which program a version maps to is the backend's
business, not the test's, so the spec schedule the chain launches on, the
predicate OL registers at genesis, and the predicate a rotation targets always
agree with the programs actually configured.

native serves every set. sp1 serves v2 and v3 only. It gets its v3 pair from
the build and its v2 pair from ``functional-tests/testdata``, since a build
only ever produces the version current source names. Proving only ever has to
cross from the deployed version to the next one, so no v0 or v1 pair is kept.
The Osaka test runs native for that reason.

The sp1 artifact paths are fixed by where ``provers/sp1/build.rs`` and
``scripts/gen_sp1_guest_params.py`` write them, so they are derived here
rather than passed in.
"""

import os
from abc import ABC, abstractmethod
from dataclasses import dataclass
from pathlib import Path
from typing import ClassVar

from common.config import AlpenProverConfig, AlpenProverProgram

_REPO_ROOT = Path(__file__).resolve().parents[2]

# Where provers/sp1/build.rs puts the guest ELFs and the acct predicate. This
# is the build of the *current* workspace source, which is the v3 program:
# both guests bake in `AlpenSpecId::V3`.
_GENERATED_DIR = _REPO_ROOT / "provers" / "sp1" / "generated"
CHUNK_ELF = _GENERATED_DIR / "guest-alpen-chunk.elf"
ACCT_ELF = _GENERATED_DIR / "guest-alpen-acct.elf"
ACCT_PREDICATE = _GENERATED_DIR / "alpen-acct.predicate"
SP1_PROOF_DEADLINE_ENV = "ALPEN_SP1_PROOF_DEADLINE_SECS"

# The v2 pair, committed rather than built. A build only ever produces one
# version -- the guests bake in the version they prove under, and current
# source names v3 -- so the older pair has to come from the tree. See the
# directory's README for how it was produced.
_SP1_TESTDATA_DIR = _REPO_ROOT / "functional-tests" / "testdata" / "sp1"
_V2_TESTDATA_DIR = _SP1_TESTDATA_DIR / "v2"
V2_CHUNK_ELF = _V2_TESTDATA_DIR / "guest-alpen-chunk.elf"
V2_ACCT_ELF = _V2_TESTDATA_DIR / "guest-alpen-acct.elf"
V2_ACCT_PREDICATE = _V2_TESTDATA_DIR / "alpen-acct.predicate"

# Where scripts/gen_sp1_guest_params.py puts the params the guests bake in.
GUEST_PARAMS_DIR = _REPO_ROOT / "target" / "sp1-guest-params"
EE_PARAMS = GUEST_PARAMS_DIR / "ee-params.json"
ALPEN_PARAMS = GUEST_PARAMS_DIR / "alpen-params.json"

#: Every spec version this binary knows, oldest first.
SPEC_VERSIONS = ("v0", "v1", "v2", "v3")

#: The spec versions a test that never crosses a rotation needs a program
#: for. A fresh chain launches on the version the current source builds, so
#: v0 to v2 -- the programs already deployed on live networks -- only show up
#: where a test rotates away from them.
DEFAULT_SPEC_VERSIONS = ("v3",)

#: The spec versions a VK-rotation test needs resident at once: the genesis
#: program, plus the successor the rotation activates. Such a test launches
#: the chain a version back, on v2, so that v3 is still ahead of it.
ROTATION_SPEC_VERSIONS = ("v2", "v3")

#: The rotation that activates Osaka. No later version adds a fork, so a test
#: of a fork activating at the boundary has to cross from v0 to v1.
OSAKA_ROTATION_SPEC_VERSIONS = ("v0", "v1")

#: A second v3 program: the same rules under a new key, the way a guest fix
#: that keeps the rules ships. Native only, since a build produces one v3
#: guest pair.
V3_REKEYED = "v3-rekeyed"

#: A rotation that keeps the spec version: from the v3 program to a second v3
#: program with another key.
SAME_VERSION_ROTATION_PROGRAMS = ("v3", V3_REKEYED)

#: The spec version each program name proves. A name is its own version,
#: except for an extra program of a version.
_PROGRAM_SPEC_VERSIONS: dict[str, str] = {
    **{spec_version: spec_version for spec_version in SPEC_VERSIONS},
    V3_REKEYED: "v3",
}


def spec_version_of(program: str) -> str:
    """The spec version the program named `program` proves."""
    return _PROGRAM_SPEC_VERSIONS[program]


# The native provers sign proofs with these Schnorr keys instead of doing real
# ZK proving. Signing with a different key still produces a validly-signed
# proof, but OL checks it against the registered predicate and rejects it, so
# a version's key and the predicate registered for it have to be chosen
# together: that is why `NativeBackend` owns both halves. These are not
# secrets (unlike SEQUENCER_PRIVATE_KEY), just fixed publicly-known values.
#
# v3 runs `EeAcctProgram::test_signing_key` / `EeChunkProgram::test_signing_key`
# from crates/proof/{acct,chunk}. It has to: the dummy OL client
# reports `EeAcctProgram::test_predicate_key()` as the expected update_vk, and
# the sequencer refuses to start unless a resident program matches it. So the
# default program is the one an env with no real OL already expects. The v0,
# v1 and v2 keys are just more deterministic values -- nothing in the crates
# points at them, and native proving never verifies anything, so each only has
# to agree with the predicate registered for its version.
#
# One chunk key serves every version: a program's chunk key only has to agree
# with its own acct key, not with any other program's.
NATIVE_CHUNK_SIGNING_KEY_HEX = "03" * 32
NATIVE_V0_ACCT_SIGNING_KEY_HEX = "04" * 32
NATIVE_V1_ACCT_SIGNING_KEY_HEX = "05" * 32
NATIVE_V2_ACCT_SIGNING_KEY_HEX = "07" * 32
NATIVE_V3_ACCT_SIGNING_KEY_HEX = "02" * 32
NATIVE_V3_REKEYED_ACCT_SIGNING_KEY_HEX = "06" * 32

# The `Bip340Schnorr` predicate each acct key above is bound to. Pinned rather
# than derived: deriving one here would need a BIP340 implementation in the
# harness, and the point of a fixture is that it doesn't move.
NATIVE_V0_ACCT_PREDICATE = (
    "Bip340Schnorr:462779ad4aad39514614751a71085f2f10e1c7a593e4e030efb5b8721ce55b0b"
)
NATIVE_V1_ACCT_PREDICATE = (
    "Bip340Schnorr:62c0a046dacce86ddd0343c6d3c7c79c2208ba0d9c9cf24a6d046d21d21f90f7"
)
NATIVE_V2_ACCT_PREDICATE = (
    "Bip340Schnorr:989c0b76cb563971fdc9bef31ec06c3560f3249d6ee9e5d83c57625596e05f6f"
)
NATIVE_V3_ACCT_PREDICATE = (
    "Bip340Schnorr:4d4b6cd1361032ca9bd2aeb9d900aa4d45d9ead80ac9423374c451a7254d0766"
)
NATIVE_V3_REKEYED_ACCT_PREDICATE = (
    "Bip340Schnorr:f006a18d5653c4edf5391ff23a61f03ff83d237e880ee61187fa9f379a028e0a"
)

#: Signing-key pair the native backend runs for each program.
_NATIVE_SIGNING_KEYS: dict[str, tuple[str, str]] = {
    "v0": (NATIVE_CHUNK_SIGNING_KEY_HEX, NATIVE_V0_ACCT_SIGNING_KEY_HEX),
    "v1": (NATIVE_CHUNK_SIGNING_KEY_HEX, NATIVE_V1_ACCT_SIGNING_KEY_HEX),
    "v2": (NATIVE_CHUNK_SIGNING_KEY_HEX, NATIVE_V2_ACCT_SIGNING_KEY_HEX),
    "v3": (NATIVE_CHUNK_SIGNING_KEY_HEX, NATIVE_V3_ACCT_SIGNING_KEY_HEX),
    V3_REKEYED: (NATIVE_CHUNK_SIGNING_KEY_HEX, NATIVE_V3_REKEYED_ACCT_SIGNING_KEY_HEX),
}

#: Predicate each native program's proofs are signed under.
_NATIVE_PREDICATES: dict[str, str] = {
    "v0": NATIVE_V0_ACCT_PREDICATE,
    "v1": NATIVE_V1_ACCT_PREDICATE,
    "v2": NATIVE_V2_ACCT_PREDICATE,
    "v3": NATIVE_V3_ACCT_PREDICATE,
    V3_REKEYED: NATIVE_V3_REKEYED_ACCT_PREDICATE,
}


class ProverBackend(ABC):
    """How a test's EE provers run, and what OL genesis must expect of them."""

    backend: ClassVar[str]

    spec_versions: tuple[str, ...]
    """The programs this backend has resident, by name. A name is the spec
    version the program proves, or an extra program of a version (see
    `spec_version_of`). The first is the genesis program; a rotation targets
    the one after it."""

    genesis_predicate: str
    """Predicate OL genesis registers for the EE account. Has to match what
    this backend's ``spec_versions[0]`` program's proofs are actually signed
    or proved with."""

    ee_params_path: Path | None
    """ee-params.json the node must reuse rather than generate, for backends
    pinned to one. Only sp1 is."""

    @abstractmethod
    def prover_config(self, datadir: Path) -> AlpenProverConfig:
        """Builds the ``[sequencer.prover]`` table, writing any files it needs
        into ``datadir``, with one ``[[sequencer.prover.programs]]`` entry per
        [`spec_versions`]."""

    @property
    @abstractmethod
    def rotation_target_predicate(self) -> str:
        """Predicate of the successor version's program -- what an admin
        `PredicateUpdate` must rotate to for proving to survive the boundary.

        Only meaningful when the backend was resolved for more than one spec
        version.
        """

    @property
    def genesis_spec_schedule(self) -> dict[str, int]:
        """``spec_schedule`` the chain's params must carry.

        Every version up to and including the genesis version activates at
        coordinate 0; whatever a rotation is still expected to activate stays
        unscheduled. So the chain launches on ``spec_versions[0]``, and the
        batches it stamps name a version this backend has a program for.
        """
        genesis_version = spec_version_of(self.spec_versions[0])
        launched = SPEC_VERSIONS[: SPEC_VERSIONS.index(genesis_version) + 1]
        return {spec_version: 0 for spec_version in launched}

    @property
    def proof_wait_scale(self) -> int:
        """Multiplier for waits that block on a proof being produced.

        Native signing returns almost immediately, so a wait sized for it is
        a wait sized for no proving at all. Real proving costs seconds per
        chunk and longer for the account proof a rotation settles behind, so
        anything waiting on that has to stretch with the backend instead of
        being pinned to one backend's timings.
        """
        return 1

    def _require_rotation_versions(self) -> None:
        if len(self.spec_versions) < 2:
            raise ValueError(
                f"{type(self).__name__} was resolved for {self.spec_versions}, so it has no "
                "rotation target; resolve it with ROTATION_SPEC_VERSIONS instead"
            )


@dataclass(frozen=True)
class NativeBackend(ProverBackend):
    """The zkaleido NativeHost: signs proofs rather than proving them."""

    backend: ClassVar[str] = "native"
    spec_versions: tuple[str, ...] = DEFAULT_SPEC_VERSIONS
    ee_params_path: None = None

    def prover_config(self, datadir: Path) -> AlpenProverConfig:
        entries = []
        for program in self.spec_versions:
            chunk_hex, acct_hex = _NATIVE_SIGNING_KEYS[program]
            chunk_key_path = datadir / f"native-chunk-signing-key-{program}.hex"
            acct_key_path = datadir / f"native-acct-signing-key-{program}.hex"
            chunk_key_path.write_text(chunk_hex)
            acct_key_path.write_text(acct_hex)
            entries.append(
                AlpenProverProgram(
                    spec_version=spec_version_of(program),
                    chunk_path=str(chunk_key_path),
                    acct_path=str(acct_key_path),
                )
            )
        return AlpenProverConfig(backend=self.backend, programs=entries)

    @property
    def genesis_predicate(self) -> str:
        return _NATIVE_PREDICATES[self.spec_versions[0]]

    @property
    def rotation_target_predicate(self) -> str:
        self._require_rotation_versions()
        return _NATIVE_PREDICATES[self.spec_versions[1]]


@dataclass(frozen=True)
class Sp1Backend(ProverBackend):
    """The real compiled guest pairs.

    The pair built from current source is the v3 program -- that is the version
    its guests bake in. The v2 pair is committed test data: the v0.5.2
    release's guest code. Holding two at once is what a rotation under sp1 needs, and it is
    the production shape: an already-deployed binary at genesis handing off to
    a new one.
    """

    backend: ClassVar[str] = "sp1"
    spec_versions: tuple[str, ...]
    ee_params_path: Path
    programs: dict[str, tuple[Path, Path]]
    """Spec version -> its (chunk ELF, acct ELF) pair."""
    predicates: dict[str, str]
    """Spec version -> the predicate that pair's acct guest proves under."""
    deadline_secs: int | None = None

    def prover_config(self, datadir: Path) -> AlpenProverConfig:
        return AlpenProverConfig(
            backend=self.backend,
            deadline_secs=self.deadline_secs,
            programs=[
                AlpenProverProgram(
                    spec_version=spec_version,
                    chunk_path=str(chunk_elf),
                    acct_path=str(acct_elf),
                )
                for spec_version, (chunk_elf, acct_elf) in self.programs.items()
            ],
        )

    @property
    def proof_wait_scale(self) -> int:
        # Measured: the slowest phase of the rotation test, settling a
        # predicate change behind an account proof, takes about 150s against
        # a native budget of 120s. The rest land in well under a minute. Four
        # leaves room for the prover network queueing without letting a test
        # that is genuinely stuck run for a quarter of an hour first.
        return 4

    @property
    def genesis_predicate(self) -> str:
        return self.predicates[self.spec_versions[0]]

    @property
    def rotation_target_predicate(self) -> str:
        self._require_rotation_versions()
        return self.predicates[self.spec_versions[1]]


#: Shared default for the many call sites that never override the backend.
NATIVE_BACKEND = NativeBackend()


def _require_built(path: Path) -> Path:
    if not path.exists():
        if _SP1_TESTDATA_DIR in path.parents:
            raise RuntimeError(
                f"{path} is missing -- it is committed test data, so a checkout should "
                "always have it (see that directory's README)"
            )
        raise RuntimeError(
            f"{path} is missing -- EE_PROVER_BACKEND=sp1 requires run_tests.sh to have built "
            "the SP1 guest pair first (see its build_sp1_guests)"
        )
    return path


#: Where each spec version's (chunk ELF, acct ELF, acct predicate) comes from.
#: v3 is built by ``run_tests.sh``; v2 is committed test data.
_SP1_ARTIFACTS: dict[str, tuple[Path, Path, Path]] = {
    "v2": (V2_CHUNK_ELF, V2_ACCT_ELF, V2_ACCT_PREDICATE),
    "v3": (CHUNK_ELF, ACCT_ELF, ACCT_PREDICATE),
}


def _optional_positive_int_env(name: str) -> int | None:
    raw_value = os.environ.get(name)
    if raw_value is None:
        return None
    try:
        value = int(raw_value)
    except ValueError as exc:
        raise ValueError(f"{name} must be a positive integer, got {raw_value!r}") from exc
    if value <= 0:
        raise ValueError(f"{name} must be a positive integer, got {value}")
    return value


def _sp1_backend(spec_versions: tuple[str, ...]) -> Sp1Backend:
    """Builds the sp1 backend for `spec_versions`."""
    unknown = [v for v in spec_versions if v not in _SP1_ARTIFACTS]
    if unknown:
        raise ValueError(
            f"the sp1 backend has no program for {unknown}: known versions are "
            f"{tuple(_SP1_ARTIFACTS)}"
        )

    programs: dict[str, tuple[Path, Path]] = {}
    predicates: dict[str, str] = {}
    for spec_version in spec_versions:
        chunk_elf, acct_elf, predicate_path = _SP1_ARTIFACTS[spec_version]
        programs[spec_version] = (_require_built(chunk_elf), _require_built(acct_elf))
        predicates[spec_version] = _require_built(predicate_path).read_text().strip()

    return Sp1Backend(
        spec_versions=spec_versions,
        ee_params_path=_require_built(EE_PARAMS),
        programs=programs,
        predicates=predicates,
        deadline_secs=_optional_positive_int_env(SP1_PROOF_DEADLINE_ENV),
    )


def resolve_prover_backend(
    spec_versions: tuple[str, ...] = DEFAULT_SPEC_VERSIONS,
) -> ProverBackend:
    """Resolves the prover backend from ``EE_PROVER_BACKEND`` (default: native).

    Args:
        spec_versions: which spec versions need a resident program. Pass
            `ROTATION_SPEC_VERSIONS` for a test that crosses a VK rotation.
    """
    backend = os.environ.get("EE_PROVER_BACKEND", "native")
    if backend == "native":
        return NativeBackend(spec_versions=spec_versions)
    if backend == "sp1":
        return _sp1_backend(spec_versions)
    raise ValueError(f"Unknown EE_PROVER_BACKEND: {backend!r} (expected: native|sp1)")
