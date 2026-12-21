#!/bin/sh
# Called by the Rust tests with a fresh, empty temporary directory.
set -eu
umask 077
cd "${1:?expected a temporary fixture directory}"
[ -z "$(ls -A)" ] || exit 1

openssl req -x509 -newkey rsa:2048 -noenc -subj '/CN=Ferripost Test CA' \
  -addext basicConstraints=critical,CA:TRUE -addext keyUsage=critical,keyCertSign,cRLSign \
  -keyout ca.key -out ca.crt -days 30

issue() {
  name=$1
  email=$2
  algorithm=$3
  usage=$4
  purpose=${5:-emailProtection}
  if [ "$algorithm" = ec ]; then
    set -- -newkey ec -pkeyopt ec_paramgen_curve:prime256v1
  else
    set -- -newkey "$algorithm"
  fi
  openssl req -new "$@" -noenc -subj "/CN=$name" \
    -keyout "$name.key" -out "$name.csr"
  cat > extensions <<EXT
basicConstraints=critical,CA:FALSE
subjectAltName=email:$email
keyUsage=critical,$usage
extendedKeyUsage=$purpose
EXT
  openssl x509 -req -in "$name.csr" -CA ca.crt -CAkey ca.key \
    -extfile extensions -days 14 -out "$name.crt"
}

issue rsa tim@me.example rsa:2048 digitalSignature,keyEncipherment
issue ec tim@me.example ec digitalSignature,keyAgreement
issue anna anna@example.org ec digitalSignature,keyAgreement
issue server server@example.org rsa:2048 digitalSignature,keyEncipherment serverAuth
issue sign sign@example.org rsa:2048 digitalSignature
issue enc enc@example.org rsa:2048 keyEncipherment

printf 'Content-Type: text/plain\r\n\r\nGeheimer Text fuer Tim\r\n' > plain
for name in rsa ec; do
  openssl pkcs12 -export -in "$name.crt" -inkey "$name.key" -certfile ca.crt \
    -passout pass:test123 -out "$name.p12"
  openssl cms -encrypt -aes256 -in plain -out "$name.eml" "$name.crt"
done
openssl pkcs12 -export -legacy -in rsa.crt -inkey rsa.key -certfile ca.crt \
  -passout pass:test123 -out legacy.p12

printf 'Content-Type: text/plain\r\n\r\nHallo Tim, signed with S/MIME.\r\n' > plain
sign() {
  openssl cms -sign -md sha256 -nosmimecap -from anna@example.org -to tim@me.example -in plain \
    -signer anna.crt -inkey anna.key "$@"
}
sign -out detached.eml
sign -nodetach -out opaque.eml
