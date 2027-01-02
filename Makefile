# The compiler is a separate, independently exportable workspace.
export MACOSX_DEPLOYMENT_TARGET ?= 11.0
export SDKROOT ?= $(shell xcrun --sdk macosx --show-sdk-path)
export CARGO_TARGET_DIR := $(CURDIR)/target
JOBS ?= 4

.PHONY: all cli checks probes test test-ui test-gpu test-app source
all: checks cli

cli:
	cargo build --release --quiet --locked -p unity-port --jobs $(JOBS)

checks: probes
	$(MAKE) -C compiler tools

probes:
	cmake -S cli -B target/native -DCMAKE_BUILD_TYPE=Release \
		-DCMAKE_OSX_ARCHITECTURES=arm64 -DCMAKE_OSX_DEPLOYMENT_TARGET="$(MACOSX_DEPLOYMENT_TARGET)" \
		-DCMAKE_OSX_SYSROOT="$(SDKROOT)" -DCMAKE_RUNTIME_OUTPUT_DIRECTORY="$(CARGO_TARGET_DIR)/release"
	cmake --build target/native --parallel $(JOBS)

test:
	$(MAKE) -C compiler test
	cargo fmt --all --check
	cargo test --locked --release --workspace
	cargo clippy --locked --release --workspace --all-targets -- -D warnings
	cargo test --locked --release -p unity-port-runtime native_startup_contract -- --ignored

test-ui:
	cargo test --locked --release -p unity-port-runtime launcher::fixtures::ui:: -- --ignored
	cargo test --locked --release -p unity-port signed_update_and_rollback -- --ignored

test-gpu:
	$(MAKE) -C compiler test-gpu
	cargo test --locked --release -p unity-integrations spatial_scaler_readback -- --ignored

test-app: export UNITY_PORT_PROFILE ?= titles/foy/profile.toml
test-app: checks
	cargo test --locked --release -p unity-port offline_application -- --ignored --nocapture

ifneq ($(wildcard experiments/coop/bench/run.py),)
.PHONY: test-coop test-coop-smoke
test-coop:
	/usr/bin/python3 -B experiments/coop/bench/run.py --case joining --pieces 64 --variant guest --profile typical $(COOP_BENCH_ARGS)

test-coop-smoke:
	/usr/bin/python3 -B -m unittest discover -s experiments/coop/bench
	/usr/bin/python3 -B experiments/coop/bench/run.py --case adaptive joining ownership inventory rejoin --pieces 64 --profile typical $(COOP_BENCH_ARGS)
endif

source:
	$(MAKE) -C compiler source
	sh compiler/export.sh foy-mac unity-port foy Makefile Cargo.toml Cargo.lock \
		compiler/Cargo.lock compiler/graphics/translate.cpp compiler/vendor/hlslcc/license.txt \
		compiler/notices/MetalPort-MIT.txt compiler/notices/shaderconv-LICENSE.txt \
		compiler/runtime/2022.3.7f1-mono.json \
		cli/Cargo.toml cli/CMakeLists.txt cli/src/main.rs cli/compatibility/metal_audit.mm \
		titles/foy/profile.toml titles/foy/checksums/windows-27697416.json titles/foy/expected.json \
		integrations/Cargo.toml integrations/packages/steam/CheckLayout.cs \
		integrations/packages/input/xbox-paths.patch integrations/packages/text/ActiveQuadIndices.cs \
		integrations/src/foy.rs integrations/packages/lights/AutoLights.cs \
		integrations/packages/coop/ReceivePump.cs integrations/packages/coop/SceneSender.cs \
		integrations/packages/coop/RestCheck.cs integrations/packages/coop/BedExit.cs integrations/packages/coop/JoinPacing.cs \
		integrations/packages/coop/PendingSupports.cs integrations/packages/coop/ScenePacket.cs \
		integrations/packages/coop/SceneQueue.cs integrations/packages/coop/SceneStream.cs \
		integrations/packages/postprocessing/Warmup.cs integrations/packages/postprocessing/Spatial.cs \
		integrations/packages/postprocessing/SelectionTargets.cs integrations/packages/postprocessing/SelectionTargetsTests.cs \
		integrations/packages/postprocessing/MetalFX.m integrations/packages/postprocessing/MetalFXTests.m \
		runtime/Cargo.toml runtime/native/Launcher.h runtime/native/LauncherApp.m \
		runtime/native/Launcher.m runtime/native/PlayerEntry.mm \
		integrations/vendor/steamworks.net/Steam.cs integrations/vendor/steamworks.net/LICENSE.md
