### Fixed
- A stored sudo password is used again for simple `sudo` commands on fish. On fish and other non-POSIX login shells the cached sudo credentials stay until sudo's own timeout.
