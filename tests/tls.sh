#!/bin/sh
# Our TLS client (src/tls.rs, src/cert.rs) against OpenSSL's server, with certificates made here.
# With "live" also one question each to OpenStreetMap and to a server with a curve.
set -eu
cd "$(dirname "$0")/.."
export TLS_DIR=build/tls-files
rm -rf $TLS_DIR; mkdir -p $TLS_DIR
new() { # name, subject, who signs, extensions, days, key, hash
    case ${6:-2048} in P-*) key="ec -pkeyopt ec_paramgen_curve:$6" ;; *) key=rsa:${6:-2048} ;; esac
    openssl req -newkey $key -nodes -keyout $TLS_DIR/$1.key -subj "/CN=$2" -out $TLS_DIR/$1.csr 2>/dev/null
    printf "$4" > $TLS_DIR/$1.ext
    openssl x509 -req -${7:-sha256} -in $TLS_DIR/$1.csr -CA $TLS_DIR/$3.pem -CAkey $TLS_DIR/$3.key -extfile $TLS_DIR/$1.ext $5 -out $TLS_DIR/$1.pem 2>/dev/null
}
for root in root other; do
    openssl req -x509 -newkey rsa:4096 -nodes -sha256 -days 100 -keyout $TLS_DIR/$root.key -subj "/CN=Same name" -out $TLS_DIR/$root.pem 2>/dev/null &
done; wait
# Curves: root and middle P-384. And a root on P-256, and one with RSA that signs with SHA-384.
for root in ec384:P-384 ec256:P-256; do
    openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:${root#*:} -nodes -sha384 -days 100 -keyout $TLS_DIR/${root%:*}.key -subj "/CN=${root%:*}" -out $TLS_DIR/${root%:*}.pem 2>/dev/null
done
sign="basicConstraints=critical,CA:TRUE"; name="subjectAltName=DNS:maps.test"
new ecmiddle Middle ec384 "$sign" "-days 50" P-384 sha384
new ecleaf x ecmiddle "$name" "-days 20" P-256 sha384 &
new ecleaf384 x ecmiddle "$name" "-days 20" P-384 sha256 &
new ecdirect x ec256 "$name" "-days 20" P-256 &
new ecrsa x ecmiddle "$name" "-days 20" 2048 sha384 &
new rsa384 x root "$name" "-days 20" 2048 sha384 &
new ec521 x ecmiddle "$name" "-days 20" P-521 &
new rsaec x root "$name" "-days 20" P-256 &
wait
# In the form of tools/roots.py. "both" has two of the same name, "ended" is over.
python3 - $TLS_DIR <<'END'
import struct, sys; sys.path.insert(0, "tools"); import roots
one, two = (roots.entry(roots.certificates(open(f"{sys.argv[1]}/{name}.pem").read())[0]) for name in ("root", "other"))
ec = [roots.entry(roots.certificates(open(f"{sys.argv[1]}/{name}.pem").read())[0]) for name in ("ec384", "ec256")]
write = lambda name, data: open(f"{sys.argv[1]}/{name}.roots", "wb").write(data)
write("root", one); write("ec", one + b"".join(ec)); write("ec1", ec[1]); write("both", two + one); write("ended", one[:4] + struct.pack(">Q", 20260101000000) + one[12:])
END
new middle Middle root "basicConstraints=critical,CA:TRUE\nkeyUsage=critical,keyCertSign" "-days 50"
new good x middle "subjectAltName=DNS:maps.test,DNS:*.wild.test\nbasicConstraints=critical,CA:FALSE" "-days 20" 3072 &
new plain x middle "subjectAltName=DNS:maps.test" "-days 20" &
new old x middle "subjectAltName=DNS:maps.test" "-not_before 20200101000000Z -not_after 20210101000000Z" &
new unknown x middle "subjectAltName=DNS:maps.test\n1.2.3.4=critical,ASN1:NULL" "-days 20" &
new foreign x other "subjectAltName=DNS:maps.test" "-days 20" &
wait
new forged x plain "subjectAltName=DNS:maps.test" "-days 20" # by one that may not sign
cat $TLS_DIR/plain.pem $TLS_DIR/middle.pem > $TLS_DIR/forged-chain.pem
rustc --edition 2021 --test -O tests/tls.rs -o build/tls-test
build/tls-test
if [ "${1:-}" = live ]; then build/tls-test --ignored --nocapture; fi
