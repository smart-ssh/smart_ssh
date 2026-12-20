### Fixed
- The stored sudo password is now sent only on servers whose login shell is recognised (sh, bash, dash, ksh, ash, mksh, posh, fish, csh, tcsh, zsh); on any other shell the command runs unchanged and the result says why.
