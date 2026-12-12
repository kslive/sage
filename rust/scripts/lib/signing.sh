# shellcheck shell=bash
# Stable local code-signing identity for dev builds: «Sage RS Dev Signing». Sourced, never executed.
#
# Why: TCC (microphone) and keychain grants are keyed by the designated requirement; an ad-hoc
# signature changes it on every build (a new prompt each time), a fixed self-signed certificate
# keeps it (`identifier "com.sage.app.rs" and certificate leaf = H"…"`).
#
# Why a dedicated keychain instead of the login keychain: codesign may use a private key without a
# "codesign wants to access key …" dialog only when the key's partition list allows it, and
# `security set-key-partition-list` needs that keychain's password — the login password, which a
# script must not ask for (lessons rule 2: no prompts). So the identity is created
# non-interactively in its own keychain with a random password kept in a 0600 file:
#
#   ~/Library/Keychains/sage-rs-dev-signing.keychain-db       (appended to the user search list:
#                                                              codesign finds identities only there)
#   ~/Library/Application Support/kit-rs/sage-rs-dev-signing.pass
#
# The certificate is self-signed (CN «Sage RS Dev Signing», codeSigning EKU, 10 years), untrusted
# (trust settings would prompt) — codesign does not need trust to sign (measured: macOS 26.5,
# no dialog, DR `certificate leaf = H"<sha1>"`). Overrides: SAGE_SIGN_KEYCHAIN / SAGE_SIGN_PASSFILE.
#
#   sage_dev_sign_ensure          # creates when missing; sets SAGE_SIGN_HASH (SHA-1) or fails
#   sage_sign_bundle <app> dev|adhoc   # xattr -cr, codesign --deep, verify --strict

[ -n "${SAGE_LIB_SIGNING_SH:-}" ] && return 0
SAGE_LIB_SIGNING_SH=1

SAGE_SIGN_NAME="Sage RS Dev Signing"
SAGE_SIGN_KEYCHAIN="${SAGE_SIGN_KEYCHAIN:-$HOME/Library/Keychains/sage-rs-dev-signing.keychain-db}"
SAGE_SIGN_PASSFILE="${SAGE_SIGN_PASSFILE:-$HOME/Library/Application Support/kit-rs/sage-rs-dev-signing.pass}"
SAGE_SIGN_HASH=""

# SHA-1 of the identity in the dedicated keychain (empty when absent).
sage_dev_sign_hash() {
  [ -f "$SAGE_SIGN_KEYCHAIN" ] || return 0
  security find-identity -p codesigning "$SAGE_SIGN_KEYCHAIN" 2>/dev/null \
    | awk -v n="\"$SAGE_SIGN_NAME\"" 'index($0, n) && $2 ~ /^[0-9A-F]{40}$/ {print $2; exit}'
}

sage_dev_sign_unlock() {
  [ -s "$SAGE_SIGN_PASSFILE" ] || return 1
  security unlock-keychain -p "$(cat "$SAGE_SIGN_PASSFILE")" "$SAGE_SIGN_KEYCHAIN" 2>/dev/null
}

sage_dev_sign_create() {
  local pw p12pw tmp rc
  echo "== creating the dev signing identity «${SAGE_SIGN_NAME}» in ${SAGE_SIGN_KEYCHAIN}" >&2
  mkdir -p "$(dirname "$SAGE_SIGN_PASSFILE")" "$(dirname "$SAGE_SIGN_KEYCHAIN")"
  pw="$(/usr/bin/openssl rand -hex 24)"
  p12pw="$(/usr/bin/openssl rand -hex 16)"
  ( umask 077; printf '%s' "$pw" > "$SAGE_SIGN_PASSFILE" )
  security delete-keychain "$SAGE_SIGN_KEYCHAIN" >/dev/null 2>&1 || rm -f "$SAGE_SIGN_KEYCHAIN"
  security create-keychain -p "$pw" "$SAGE_SIGN_KEYCHAIN"
  security set-keychain-settings "$SAGE_SIGN_KEYCHAIN"          # no auto-lock timeout, no lock on sleep
  security unlock-keychain -p "$pw" "$SAGE_SIGN_KEYCHAIN"
  tmp="$(mktemp -d)"
  # Key material only lives in $tmp, removed whatever happens inside the subshell (errexit does
  # not apply inside a `( … ) && …` list, hence the explicit `|| exit`).
  (
    cat > "$tmp/req.cnf" <<CNF
[req]
distinguished_name = dn
x509_extensions = ext
prompt = no
[dn]
CN = $SAGE_SIGN_NAME
[ext]
basicConstraints = critical, CA:false
keyUsage = critical, digitalSignature
extendedKeyUsage = critical, codeSigning
subjectKeyIdentifier = hash
CNF
    /usr/bin/openssl req -x509 -newkey rsa:2048 -sha256 -days 3650 -nodes -config "$tmp/req.cnf" \
      -keyout "$tmp/key.pem" -out "$tmp/cert.pem" 2>/dev/null || exit 1
    # LibreSSL's PKCS#12 defaults (3DES/SHA-1) are what `security import` reads.
    /usr/bin/openssl pkcs12 -export -inkey "$tmp/key.pem" -in "$tmp/cert.pem" -name "$SAGE_SIGN_NAME" \
      -out "$tmp/id.p12" -passout "pass:$p12pw" || exit 1
    security import "$tmp/id.p12" -k "$SAGE_SIGN_KEYCHAIN" -P "$p12pw" -T /usr/bin/codesign >/dev/null || exit 1
    # Lets codesign use the key without any dialog (needs only this keychain's own password).
    security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$pw" "$SAGE_SIGN_KEYCHAIN" >/dev/null || exit 1
  ) && rc=0 || rc=$?
  rm -rf "$tmp"
  return $rc
}

# Appends the dedicated keychain to the user search list (existing entries kept, idempotent).
sage_dev_sign_searchlist() {
  local list=() k
  while IFS= read -r k; do
    k="$(printf '%s' "$k" | sed 's/^ *"//; s/"$//')"
    [ -n "$k" ] || continue
    [ "$k" = "$SAGE_SIGN_KEYCHAIN" ] && return 0
    list+=("$k")
  done < <(security list-keychains -d user)
  security list-keychains -d user -s ${list[@]+"${list[@]}"} "$SAGE_SIGN_KEYCHAIN"
}

sage_dev_sign_ensure() {
  SAGE_SIGN_HASH="$(sage_dev_sign_hash)"
  if [ -z "$SAGE_SIGN_HASH" ] || ! sage_dev_sign_unlock; then
    sage_dev_sign_create
    SAGE_SIGN_HASH="$(sage_dev_sign_hash)"
  fi
  [ -n "$SAGE_SIGN_HASH" ] || { echo "error: dev signing identity unavailable in $SAGE_SIGN_KEYCHAIN" >&2; return 1; }
  sage_dev_sign_searchlist
}

# sage_sign_bundle <app> dev|adhoc — signs (deep: nested helpers too) without hardened runtime,
# like 1.1.0, and verifies strictly.
sage_sign_bundle() {
  local app="$1" mode="$2"
  xattr -cr "$app"
  if [ "$mode" = dev ]; then
    sage_dev_sign_ensure
    codesign --force --deep --keychain "$SAGE_SIGN_KEYCHAIN" --sign "$SAGE_SIGN_HASH" "$app"
  else
    codesign --force --deep --sign - "$app"
  fi
  codesign --verify --deep --strict "$app"
  echo "signed $(basename "$app"): $([ "$mode" = dev ] && echo "«${SAGE_SIGN_NAME}» (${SAGE_SIGN_HASH})" || echo ad-hoc); DR: $(codesign -d -r- "$app" 2>&1 | sed -n 's/^designated => //p')"
}
