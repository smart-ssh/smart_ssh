### Security
- "Open locally" no longer hands server files that the system would run,
  install or follow (programs, scripts, installers, shortcuts) to the default
  application; they open only with an application set for their type under
  Settings → Files.
- The local copy of a file opened locally is marked as downloaded (Windows
  Zone.Identifier, macOS quarantine).
- On Windows, server file names with a colon are no longer saved as local
  copies, and more file types (certificates, web archives, disk images and
  others) count as types that only open with an application set for them.
- More file types on macOS (profiles, certificates, keychains, web archives,
  extensions), on Linux (Windows script and help types opened by Wine) and
  under WSL (the Windows list) only open with an application set for them,
  as does any file extension with characters outside ASCII.
- "Open locally" takes the application for a file type from the saved
  settings only.
- More file types (for example terminal sessions, certificates and Office query files) only open locally with an application set for them, and a shell, interpreter, terminal, launcher, a program that hands the file on to the default application, a program that cannot be found or one in the app's own folders or the download folder, or a file that is not a plain program (a batch file or a script run by an interpreter, for example) can no longer be set as that application.
