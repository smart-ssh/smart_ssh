### Security
- Writing a file with the stored sudo password now works the same with every
  common login shell on the server (sh, bash, zsh, csh/tcsh, fish): file paths reach
  `cp` and `install` unchanged. A path with control characters is refused.
  The start folder of the terminal is quoted the same way.
