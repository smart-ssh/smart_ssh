### Security
- "Open locally" no longer hands server files that the system would run,
  install or follow (programs, scripts, installers, shortcuts) to the default
  application; they open only with an application set for their type under
  Settings › Files.
- The local copy of a file opened locally is marked as downloaded (Windows
  Zone.Identifier, macOS quarantine).
- On Windows, server file names with a colon are no longer saved as local
  copies, and more file types (certificates, web archives, disk images and
  others) count as types that only open with an application set for them.
