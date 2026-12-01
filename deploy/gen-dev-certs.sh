#!/bin/sh
# Generates a development CA and one server certificate for the compose gateways, so gateways can verify
# each other over TLS when they route a session to the node that owns it.
#
#   gen-dev-certs.sh [DIR]            (default /certs)
#
# Output in DIR: ca.pem (give to OXIDITE_PEER_CA), gateway.pem + gateway.key (OXIDITE_TLS_CERT/KEY).
# The certificate covers gateway-1, gateway-2, localhost and 127.0.0.1. The CA key is deleted after
# signing. Development only: both gateways share one key. Idempotent.
set -eu

dir="${1:-/certs}"
mkdir -p "$dir"
cd "$dir"
if [ -s ca.pem ] && [ -s gateway.pem ] && [ -s gateway.key ]; then
    echo "gen-dev-certs: certificates already present in $dir" >&2
    exit 0
fi

umask 077
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes \
    -keyout ca.key -out ca.pem -days 30 -subj "/CN=oxidite-dev-ca" \
    -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign,cRLSign" >/dev/null 2>&1
openssl req -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes \
    -keyout gateway.key -out gateway.csr -subj "/CN=oxidite-gateway" >/dev/null 2>&1
printf 'subjectAltName=DNS:gateway-1,DNS:gateway-2,DNS:localhost,IP:127.0.0.1\nbasicConstraints=CA:FALSE\n' > ext.cnf
openssl x509 -req -in gateway.csr -CA ca.pem -CAkey ca.key -CAcreateserial \
    -out gateway.pem -days 30 -extfile ext.cnf >/dev/null 2>&1
rm -f ca.key ca.srl gateway.csr ext.cnf
chmod 644 ca.pem gateway.pem
echo "gen-dev-certs: wrote ca.pem, gateway.pem, gateway.key to $dir" >&2
