### Security
- Shells and interpreters that read their code from standard input now ask for confirmation in many more spellings (`bash +s`, `python3 -i`, `//dev/./stdin`, `/dev/std*`, `~/stdin`), also for script words like `"$SCRIPT"` or an unquoted `$DIR/run.sh`.
