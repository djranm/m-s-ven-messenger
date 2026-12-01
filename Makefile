FLUTTER ?= flutter
GO ?= go
linux_arch := $(subst aarch64,arm64,$(subst x86_64,x64,$(shell uname -m)))
bundle := app/build/linux/$(linux_arch)/release/bundle
apk := app/build/app/outputs/flutter-apk/app-release.apk

.PHONY: help linux linux-server linux-client android
help:
	@echo 'make linux    - dist/linux/msvd and dist/linux/client/ (keep the entire bundle)'
	@echo 'make android  - dist/android/msv-release.apk (requires app/android/key.properties)'

linux: linux-server linux-client

linux-server:
	mkdir -p dist/linux
	cd server && CGO_ENABLED=0 "$(GO)" build -trimpath -o ../dist/linux/msvd ./cmd/msvd

linux-client:
	cd app && "$(FLUTTER)" build linux --release
	test -x "$(bundle)/msv" && test -s "$(bundle)/lib/libmsv_bridge.so"
	test -s "$(bundle)/lib/libcnativeapi.so" && test -d "$(bundle)/data/flutter_assets"
	mkdir -p dist/linux
	rm -rf dist/linux/client
	cp -a "$(bundle)" dist/linux/client

android:
	@test -f app/android/key.properties || { echo 'Release signing requires app/android/key.properties (storeFile, storePassword, keyAlias, keyPassword).' >&2; exit 1; }
	cd app && "$(FLUTTER)" build apk --release --target-platform android-arm,android-arm64,android-x64
	@for abi in armeabi-v7a arm64-v8a x86_64; do \
		unzip -Z1 "$(apk)" "lib/$$abi/libmsv_bridge.so" >/dev/null || exit 1; \
	done
	mkdir -p dist/android
	cp "$(apk)" dist/android/msv-release.apk
