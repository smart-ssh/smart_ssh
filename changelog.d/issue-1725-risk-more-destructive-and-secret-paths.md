### Security
- More destructive commands (e.g. `shred`, `wipefs`, `find -delete`, `zfs destroy`, SQL `DROP TABLE`) are now rated red and ask for confirmation, and more credential files (Terraform state, KeePass, Azure and gcloud credentials) count as secret paths.
