FLUTTER ?= $(if $(shell command -v flutter),flutter,$(or $(wildcard $(HOME)/development/flutter/bin/flutter),flutter))
GO ?= go
linux_arch := $(subst aarch64,arm64,$(subst x86_64,x64,$(shell uname -m)))
bundle := app/build/linux/$(linux_arch)/release/bundle
apk := app/build/app/outputs/flutter-apk/app-release.apk

.PHONY: help server linux linux-server linux-client android clean
help:
	@echo 'make server   - dist/linux/msvd and dist/linux/msvd.example.json'
	@echo 'make linux    - dist/linux/client/ (keep the entire bundle)'
	@echo 'make android  - dist/android/msv-release.apk (sets up release signing on first use)'
	@echo 'make clean    - remove release outputs and local Flutter/Rust build products; keep server data and configuration'

clean:
	cd app && "$(FLUTTER)" clean
	rm -rf core/target dist/linux/client
	rm -f dist/linux/msvd dist/linux/msvd.example.json dist/android/msv-release.apk

linux-server: server
linux-client: linux

server:
	mkdir -p dist/linux
	cd server && CGO_ENABLED=0 "$(GO)" build -trimpath -o ../dist/linux/msvd ./cmd/msvd
	cp server/msvd.example.json dist/linux/msvd.example.json

linux:
	cd app && "$(FLUTTER)" build linux --release
	test -x "$(bundle)/msv" && test -s "$(bundle)/lib/libmsv_bridge.so"
	test -s "$(bundle)/lib/libcnativeapi.so" && test -d "$(bundle)/data/flutter_assets"
	mkdir -p dist/linux
	rm -rf dist/linux/client
	cp -a "$(bundle)" dist/linux/client

android:
	@sh app/tool/android_signing.sh
	@cd app && sh tool/android_flutter.sh "$(FLUTTER)" build apk --release --target-platform android-arm,android-arm64,android-x64
	@for abi in armeabi-v7a arm64-v8a x86_64; do \
		unzip -Z1 "$(apk)" "lib/$$abi/libmsv_bridge.so" >/dev/null || exit 1; \
	done
	mkdir -p dist/android
	cp "$(apk)" dist/android/msv-release.apk
