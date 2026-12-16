# FOY consumes a standalone compiler and adds player, package and SDK checks.
export MACOSX_DEPLOYMENT_TARGET ?= 11.0
export SDKROOT ?= $(shell xcrun --sdk macosx --show-sdk-path)
TITLE := titles/foy
export CARGO_TARGET_DIR := $(CURDIR)/$(TITLE)/target
JOBS ?= 4

.PHONY: all adapter checks probes test test-ui test-gpu test-app source
all: checks adapter

adapter:
	cargo build --release --quiet --locked --manifest-path $(TITLE)/Cargo.toml --jobs $(JOBS)

checks: probes
	$(MAKE) -C compiler tools

probes:
	cmake -S $(TITLE) -B $(TITLE)/target/native -DCMAKE_BUILD_TYPE=Release \
		-DCMAKE_OSX_ARCHITECTURES=arm64 -DCMAKE_OSX_DEPLOYMENT_TARGET="$(MACOSX_DEPLOYMENT_TARGET)" \
		-DCMAKE_OSX_SYSROOT="$(SDKROOT)" -DCMAKE_RUNTIME_OUTPUT_DIRECTORY="$(CARGO_TARGET_DIR)/release"
	cmake --build $(TITLE)/target/native --parallel $(JOBS)

test:
	$(MAKE) -C compiler test
	cd $(TITLE) && cargo fmt --all --check
	cd $(TITLE) && cargo test --locked --release
	cd $(TITLE) && cargo clippy --locked --release --all-targets -- -D warnings
	cd $(TITLE) && cargo test --locked --release --bin foy-mac native_startup_contract -- --ignored

test-ui:
	cd $(TITLE) && cargo test --locked --release --bin foy-mac -- --ignored \
		launcher::fixtures::ui:: signed_update_and_rollback

test-gpu:
	$(MAKE) -C compiler test-gpu

test-app: checks
	cd $(TITLE) && cargo test --locked --release --bin foy-mac offline_ -- --ignored --nocapture

source:
	$(MAKE) -C compiler source
	sh compiler/export.sh foy-mac foy build.sh Makefile compiler/Cargo.lock \
		compiler/graphics/translate.cpp compiler/vendor/hlslcc/license.txt \
		compiler/notices/MetalPort-MIT.txt compiler/notices/shaderconv-LICENSE.txt \
		$(TITLE)/Cargo.toml $(TITLE)/Cargo.lock $(TITLE)/CMakeLists.txt $(TITLE)/src/main.rs \
		$(TITLE)/checksums/windows-26728037.json $(TITLE)/checksums/unity-runtime.json \
		$(TITLE)/profile.json $(TITLE)/compatibility/metal_audit.mm \
		$(TITLE)/packages/steam/CheckLayout.cs $(TITLE)/packages/input/xbox-paths.patch \
		$(TITLE)/packages/text/ActiveQuadIndices.cs $(TITLE)/packages/postprocessing/Warmup.cs \
		$(TITLE)/launcher/Launcher.h $(TITLE)/launcher/LauncherApp.m \
		$(TITLE)/launcher/Launcher.m $(TITLE)/launcher/PlayerEntry.mm \
		$(TITLE)/vendor/steamworks.net/Steam.cs $(TITLE)/vendor/steamworks.net/LICENSE.md
