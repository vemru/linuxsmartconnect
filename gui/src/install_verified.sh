# Fixed script passed to pkexec/sudo. Only read the package from stdin, opened
# by the unprivileged caller. Never reopen a user-controlled path as root.
set -eu
PATH=/usr/bin:/bin
export PATH
umask 077
case "$1" in
    pacman) suffix=pkg.tar.zst; set -- "$2" pacman -U --noconfirm ;;
    dnf) suffix=rpm; set -- "$2" dnf -y --setopt=localpkg_gpgcheck=1 install ;;
    apt) suffix=deb; export DEBIAN_FRONTEND=noninteractive; set -- "$2" apt-get install -y ;;
    rpm-ostree) suffix=rpm; set -- "$2" rpm-ostree install ;;
    *) exit 2 ;;
esac
expected=$1
shift
dir=$(mktemp -d /var/tmp/smartconnect.XXXXXXXX)
trap 'rm -rf -- "$dir"' EXIT
file=$dir/update.$suffix
head -c 536870913 > "$file"
actual=$(sha256sum "$file")
if [ "${actual%% *}" != "$expected" ]; then
    echo 'Package changed since verification. Download it again.' >&2
    exit 1
fi
if [ "$suffix" = rpm ]; then
    rpmkeys --define '_pkgverify_level all' --checksig "$file" || {
        echo 'RPM signature rejected. Verify the Smart Connect signing key in the installation guide.' >&2
        exit 1
    }
fi
"$@" "$file" </dev/null
