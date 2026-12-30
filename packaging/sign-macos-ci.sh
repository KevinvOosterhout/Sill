#!/bin/bash
# GitHub-hosted macOS runner only. Keep the signing identity in a temporary keychain.
set -euo pipefail
[[ ${GITHUB_ACTIONS:-} == true && ${SILL_RUNNER:-} == github-hosted ]]
if [[ -z "${MAC_CERTIFICATE:-}${MAC_SIGN_IDENTITY:-}${MAC_CERT_PASSWORD:-}${APPLE_ID:-}${APPLE_TEAM:-}${APPLE_PASSWORD:-}" ]]; then
    exec packaging/macos.sh
fi
: "${MAC_CERTIFICATE:?}" "${MAC_CERT_PASSWORD:?}" "${MAC_SIGN_IDENTITY:?}"
: "${APPLE_ID:?}" "${APPLE_TEAM:?}" "${APPLE_PASSWORD:?}"
umask 077
dir=$(mktemp -d "$RUNNER_TEMP/sill.XXXXXXXX")
keychain="$dir/build.keychain-db"
old=$(security default-keychain -d user | tr -d '"')
old=${old#"    "}
cleanup() {
    security default-keychain -d user -s "$old"
    security delete-keychain "$keychain"
    rm -rf "$dir"
}
password=$(openssl rand -hex 32)
security create-keychain -p "$password" "$keychain"
trap cleanup EXIT
security set-keychain-settings -lut 3600 "$keychain"
security unlock-keychain -p "$password" "$keychain"
security list-keychains -d user -s "$keychain" "$old"
security default-keychain -d user -s "$keychain"
printf '%s' "$MAC_CERTIFICATE" | base64 -D > "$dir/sign.p12"
security import "$dir/sign.p12" -k "$keychain" -P "$MAC_CERT_PASSWORD" -T /usr/bin/codesign
security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$password" "$keychain" >/dev/null
export MAC_NOTARY_PROFILE=sill-notary
xcrun notarytool store-credentials "$MAC_NOTARY_PROFILE" --apple-id "$APPLE_ID" --team-id "$APPLE_TEAM" --password "$APPLE_PASSWORD"
unset MAC_CERTIFICATE MAC_CERT_PASSWORD APPLE_ID APPLE_TEAM APPLE_PASSWORD
packaging/macos.sh
