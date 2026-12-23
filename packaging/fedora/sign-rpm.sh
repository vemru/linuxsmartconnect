#!/bin/bash
# Run in a disposable Fedora container. The release key arrives only on stdin.
set -euo pipefail
umask 077
rpm_file=$1
public_key=$2
export GNUPGHOME
GNUPGHOME=$(mktemp -d)
trap 'gpgconf --kill all || true; rm -rf -- "$GNUPGHOME"' EXIT
case "$3" in
    release)
        test -s "$public_key"
        gpg --batch --import
        ;;
    rehearsal)
        gpg --batch --pinentry-mode loopback --passphrase '' --quick-generate-key \
            'Disposable RPM rehearsal' rsa3072 sign 1d
        gpg --armor --export > "$public_key"
        ;;
    *) exit 2 ;;
esac
fingerprint=$(gpg --batch --with-colons --show-keys "$public_key" |
    awk -F: '$1=="fpr" && !seen++ {print $10}')
[[ $fingerprint =~ ^[A-F0-9]{40}$ ]]
rpmsign --define "_openpgp_sign_id $fingerprint" --addsign "$rpm_file"
# Verify against only the pinned public key, not the container's Fedora keyring.
db="$GNUPGHOME/rpmdb"
mkdir "$db"
rpmkeys --dbpath "$db" --import "$public_key"
rpmkeys --dbpath "$db" --define '_pkgverify_level all' --checksig "$rpm_file"
