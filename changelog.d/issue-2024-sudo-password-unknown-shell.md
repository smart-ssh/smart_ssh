### Fixed
- The stored sudo password is no longer sent on a server whose login shell is not recognised (it was only sent on POSIX shells, fish, csh, tcsh and zsh); the command runs unchanged and the result says why.
