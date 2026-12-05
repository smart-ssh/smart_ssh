# Runs as root before the daemon: a root-owned chroot directory (sshd
# requires every component to be root-owned and not group/world-writable).
set -eu
root=/srv/sftp-root
mkdir -p "$root/home/testuser"
echo chroot > "$root/marker.txt"
chown -R root:root "$root"
chmod 755 "$root" "$root/home" "$root/home/testuser"
