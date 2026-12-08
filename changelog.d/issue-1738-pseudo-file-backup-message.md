### Changed
- When a confirmed AI write fails because the file is a special file (e.g. under `/proc`) whose real size exceeds its reported size, the chat error now names the cause and says the file was not changed.
