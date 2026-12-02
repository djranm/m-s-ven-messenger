#!/bin/sh
set -eu
umask 077

die() { printf '%s\n' "$*" >&2; exit 1; }
local_config=app/android/key.properties
if [ -f "$local_config" ]; then exit 0; fi
if [ -e "$local_config" ] || [ -L "$local_config" ]; then die "Invalid $local_config; restore your signing configuration."; fi

dir=${HOME:?}/.local/share/msv-signing
mkdir -p "$dir"
if [ -f "$dir/key.properties" ] && [ -s "$dir/msv-release.p12" ]; then exit 0; fi
mkdir "$dir/.setup-lock" || die "Signing setup locked: $dir/.setup-lock. Check for another build before removing a stale lock."
tmp=$dir/.setup-lock
trap 'rm -rf "$tmp"' EXIT
trap 'exit 1' HUP INT TERM
if [ -f "$dir/key.properties" ] && [ -s "$dir/msv-release.p12" ]; then exit 0; fi
for file in "$dir/msv-release.p12" "$dir/key.properties"; do
    if [ -e "$file" ] || [ -L "$file" ]; then die "Incomplete signing setup in $dir. Restore the original key and properties; refusing to replace them."; fi
done
openssl rand -hex 32 > "$tmp/password"
keytool -genkeypair -noprompt -storetype PKCS12 -keystore "$tmp/msv-release.p12" \
    -storepass:file "$tmp/password" -keypass:file "$tmp/password" -alias msv-release \
    -keyalg RSA -keysize 3072 -validity 10000 -dname 'CN=m-s-ven messenger'
IFS= read -r password < "$tmp/password"
printf 'storeFile=msv-release.p12\nkeyAlias=msv-release\nstorePassword=%s\nkeyPassword=%s\n' \
    "$password" "$password" > "$tmp/key.properties"
ln "$tmp/msv-release.p12" "$dir/msv-release.p12"
ln "$tmp/key.properties" "$dir/key.properties"
printf 'Created Android release signing identity in %s. Back up both files securely.\n' "$dir"
