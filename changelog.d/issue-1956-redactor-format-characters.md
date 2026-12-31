### Security
- Secrets are now masked even when invisible characters (zero-width spaces, soft hyphens, text-direction marks) are hidden inside them, as in text copied from web pages or PDFs.
- Session secrets that overlap each other are now masked as a whole, without leaving a readable rest.
