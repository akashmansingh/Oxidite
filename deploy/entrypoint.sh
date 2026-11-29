#!/bin/sh
# Container entrypoint for oxidited.
#
# oxidited refuses to bind a non-loopback address (which a published container port requires)
# without TLS. If OXIDITE_TLS_CERT / OXIDITE_TLS_KEY name files that do not exist yet, generate a
# short-lived self-signed development certificate for them. Mount real certificates at those
# paths (or point the variables at them) for anything beyond local development.
set -eu

cert="${OXIDITE_TLS_CERT:-}"
key="${OXIDITE_TLS_KEY:-}"

if [ -n "$cert" ] && [ -n "$key" ] && { [ ! -s "$cert" ] || [ ! -s "$key" ]; }; then
    mkdir -p "$(dirname "$cert")" "$(dirname "$key")"
    umask 077
    openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes \
        -keyout "$key" -out "$cert" -days 30 -subj "/CN=localhost" \
        -addext "subjectAltName=DNS:localhost,IP:127.0.0.1" >/dev/null 2>&1
    echo "entrypoint: generated a self-signed development TLS certificate (not for production)" >&2
fi

exec oxidited "$@"
