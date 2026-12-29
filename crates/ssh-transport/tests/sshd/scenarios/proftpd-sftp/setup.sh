# Runs as root before the daemon: authorize the per-run test keys. mod_sftp
# reads RFC 4716 files, so the OpenSSH public keys are converted.
set -eu
dir=/etc/proftpd/authorized_keys
mkdir -p "$dir"
: > "$dir/testuser"
for k in user_ed25519 user_rsa; do
  ssh-keygen -e -m RFC4716 -f "/keys/$k.pub" >> "$dir/testuser"
done
chmod 755 "$dir"
chmod 644 "$dir/testuser"
