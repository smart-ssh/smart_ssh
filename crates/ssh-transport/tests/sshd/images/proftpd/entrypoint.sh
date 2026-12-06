#!/bin/sh
# Host key is generated per container start (mod_sftp reads RSA keys in PEM
# format); the scenario may bring its own proftpd.conf and a setup.sh (runs as
# root first).
set -eu
ssh-keygen -q -t rsa -b 2048 -m PEM -N '' -f /etc/proftpd/ssh_host_rsa_key
if [ -f /scenario/setup.sh ]; then sh /scenario/setup.sh; fi
cfg=/etc/proftpd/proftpd.conf
if [ -f /scenario/proftpd.conf ]; then cfg=/scenario/proftpd.conf; fi
exec /usr/sbin/proftpd --nodaemon -c "$cfg"
