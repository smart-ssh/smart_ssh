# Throw-away ProFTPD with mod_sftp for the end-to-end suite
# (tests/sshd/README.md): a server that speaks only SFTP and refuses shell and
# exec requests. Packaged by the pinned Debian release; the proftpd version is
# pinned to the 1.3.8 series shipped there.
FROM debian:12-slim@sha256:e67eeead736ff7bbe258ef088bff683635c561b1fcfefad0806c1df4ab49ce0e
RUN apt-get update \
 && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
      proftpd-core=1.3.8* proftpd-mod-crypto=1.3.8* openssh-client netcat-openbsd \
 && rm -rf /var/lib/apt/lists/* \
 && useradd -m -s /bin/sh testuser && echo 'testuser:testpass' | chpasswd
COPY entrypoint.sh /entrypoint.sh
COPY proftpd.conf /etc/proftpd/proftpd.conf
EXPOSE 22
ENTRYPOINT ["/bin/sh", "/entrypoint.sh"]
