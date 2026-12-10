### Fixed
- Saving a file through the sudo fallback now also works on servers whose `ln` has no `-T` option (e.g. BSD, macOS); the safety backup still never overwrites an existing name.
