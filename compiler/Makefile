# Build the independent toolchain from this checkout.
export MACOSX_DEPLOYMENT_TARGET ?= 11.0
export SDKROOT ?= $(shell xcrun --sdk macosx --show-sdk-path)
BUILD := ../.build/unity-mac/cmake
JOBS ?= 4

.PHONY: all tools cli test test-native test-gpu source
all: tools cli
	install -m 755 target/release/unity-mac ../.build/unity-mac/bin/unity-mac

tools:
	cmake -S . -B $(BUILD) -DCMAKE_BUILD_TYPE=Release \
		-DCMAKE_OSX_ARCHITECTURES=arm64 -DCMAKE_OSX_DEPLOYMENT_TARGET="$(MACOSX_DEPLOYMENT_TARGET)" \
		-DCMAKE_OSX_SYSROOT="$(SDKROOT)"
	cmake --build $(BUILD) --parallel $(JOBS) --target h2m dxbc2msl check check-links

cli:
	cargo build --release --locked --jobs $(JOBS)

test:
	cargo fmt --all --check
	cargo test --workspace --locked --release
	cargo clippy --workspace --locked --release --all-targets -- -D warnings

test-gpu: export UNITY_MAC_TEST_GPU = 1
test-gpu: test-native

test-native: all
	UNITY_MAC_TEST_CLI="$(CURDIR)/../.build/unity-mac/bin/unity-mac" \
		cargo test -p unity-serialized --locked --release --lib tests::native:: -- --ignored

# Run in the full repository. The archive builds without the original FOY tree.
source:
	sh source.sh
