#!/bin/bash
# Build and sign both macOS binaries of a release, into the current directory:
#   mafold-<triple> and mafold-<triple>.sha256, for arm64 and x86_64.
#
#   scripts/release-mac.sh <X.Y.Z…>      the version the binary must report
#
# Two places run it, on the same tree: the public repo's release.yml on a GitHub
# Mac, and the monorepo's cli-mac-build.yml on ops-mac, which is somebody's own
# computer. So it leaves nothing behind there: the keychain, the certificate and
# the changed keychain search list are gone when it ends, however it ends.
# macOS's /bin/bash is 3.2: no associative arrays, no ${x,,}.
#
# One Mac builds BOTH targets (arm64 and x86_64 cross-compile either way).
#
# Code signing (Developer ID): an ADHOC-signed binary is keyed in macOS TCC by
# its cdhash, so every auto-update (new bytes) INVALIDATES a Full-Disk-Access
# grant and re-prompts the user. A stable Developer ID identity + a FIXED
# identifier gives TCC a durable "designated requirement": the grant survives
# every update. Notarization keeps Gatekeeper happy on downloaded binaries.
#
# Env: CERT_P12 (base64), CERT_PW                       required
#      NOTARY_P8 (base64), NOTARY_KEY_ID, NOTARY_ISSUER  optional
#      CARGO_TARGET_DIR                                  optional
set -euo pipefail

want="${1:?usage: release-mac.sh <version>}"
# STABLE across ALL releases: TCC keys the grant on (identifier + Team ID).
# NEVER change these or every user's grant breaks.
MAC_IDENTIFIER=com.mafold.cli
MAC_TEAM_ID=UGZPUZZYDD
TARGETS="aarch64-apple-darwin x86_64-apple-darwin"

# HARD FAIL, not a warning: shipping an adhoc binary silently breaks the
# Full-Disk-Access grant of every existing user. And before the build, not after.
if [ -z "${CERT_P12:-}" ] || [ -z "${CERT_PW:-}" ]; then
  echo "::error::MACOS_CERT_P12_BASE64 / MACOS_CERT_PASSWORD are not set on this repo. Signing is mandatory: an adhoc binary invalidates every user's Full Disk Access grant."
  exit 1
fi

# The compiler gets none of the signing secrets: a dependency's build script
# runs as us and could read them.
for target in $TARGETS; do
  env -u CERT_P12 -u CERT_PW -u NOTARY_P8 -u NOTARY_KEY_ID -u NOTARY_ISSUER \
    cargo build --release --target "$target"
  cp "${CARGO_TARGET_DIR:-target}/$target/release/mafold" "mafold-$target"
  # rustc strips with its own rust-objcopy, which can't start on every Mac (it
  # looks for a libLLVM the toolchain doesn't have there) and then only warns.
  strip -S "mafold-$target"
  # A Mac with Homebrew can hand the linker a library no user's Mac has.
  foreign=$(otool -L "mafold-$target" | sed 1d | awk '{print $1}' | grep -vE '^(/usr/lib/|/System/Library/)' || true)
  [ -z "$foreign" ] || { echo "::error::mafold-$target links libraries only this Mac has: $foreign"; exit 1; }
done

# ── sign ────────────────────────────────────────────────────────────────────
tmp="$(mktemp -d)"
KC="$tmp/mafold.keychain-db"
# The search list as it was, one path a line (a path can hold a space).
security list-keychains -d user | sed -E 's/^ *"(.*)"$/\1/' > "$tmp/keychains"
search_list() { # [a keychain to put first] + the list as it was
  local k; local -a all=()
  [ -z "${1:-}" ] || all+=("$1")
  while IFS= read -r k; do [ -z "$k" ] || all+=("$k"); done < "$tmp/keychains"
  security list-keychains -d user -s ${all[@]+"${all[@]}"}
}
cleanup() {
  search_list || true
  security delete-keychain "$KC" 2>/dev/null || true
  rm -rf "$tmp"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

KCPW="$(uuidgen)"
security create-keychain -p "$KCPW" "$KC"
security set-keychain-settings -lut 21600 "$KC"
security unlock-keychain -p "$KCPW" "$KC"
printf '%s' "$CERT_P12" | base64 --decode > "$tmp/cert.p12"
security import "$tmp/cert.p12" -k "$KC" -P "$CERT_PW" -T /usr/bin/codesign
rm -f "$tmp/cert.p12"
security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$KCPW" "$KC" >/dev/null
search_list "$KC"
IDENTITY="$(security find-identity -v -p codesigning "$KC" | grep 'Developer ID Application' | head -1 | grep -oE '[0-9A-F]{40}' || true)"
[ -n "$IDENTITY" ] || { echo "::error::no valid Developer ID Application identity in MACOS_CERT_P12_BASE64"; exit 1; }
echo "signing identity: $IDENTITY"

[ -z "${NOTARY_P8:-}" ] || printf '%s' "$NOTARY_P8" | base64 --decode > "$tmp/notary.p8"
for target in $TARGETS; do
  f="mafold-$target"
  codesign --force --timestamp --options runtime --keychain "$KC" \
    --identifier "$MAC_IDENTIFIER" --sign "$IDENTITY" "$f"
  codesign --verify --strict --verbose=2 "$f"
  signed="$(codesign -dv "$f" 2>&1)"
  for line in "Identifier=$MAC_IDENTIFIER" "TeamIdentifier=$MAC_TEAM_ID"; do
    grep -qx "$line" <<<"$signed" || { echo "::error::$f is not signed with $line"; exit 1; }
  done
  if [ -f "$tmp/notary.p8" ]; then
    ditto -c -k --keepParent "$f" "$tmp/$f.zip" # notarytool needs an archive, not a bare Mach-O
    xcrun notarytool submit "$tmp/$f.zip" \
      --key "$tmp/notary.p8" --key-id "$NOTARY_KEY_ID" --issuer "$NOTARY_ISSUER" --wait
    # can't staple a bare executable: Gatekeeper checks the ticket online
  else
    echo "::warning::notary secrets unset: signed but NOT notarized (Gatekeeper may warn on download; Full Disk Access still works from the Developer ID signature)."
  fi
done

# ── what ships ──────────────────────────────────────────────────────────────
for target in $TARGETS; do # of the signed bytes
  shasum -a 256 "mafold-$target" | awk '{print $1}' > "mafold-$target.sha256"
done
case "$(uname -m)" in arm64) mine=aarch64-apple-darwin ;; *) mine=x86_64-apple-darwin ;; esac
said="$("./mafold-$mine" --version)"
[ "$said" = "mafold $want" ] || { echo "::error::mafold-$mine says '$said', not 'mafold $want'"; exit 1; }
echo "$said, both architectures, signed by $MAC_TEAM_ID ✓"
