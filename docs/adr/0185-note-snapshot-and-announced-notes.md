# ADR 0185 — Note snapshot in the system text, announced notes, and failed lookups

## Status

Accepted · Issue: #2047 · Spec 0064 Part 8

## Context

A note change inside the system text invalidates every cached history block behind it. A confirmed `propose_note_update` changed the note often, and each change rewrote the whole cached history. The issue asks to freeze the notes in the system text and to tell the model about changes through the history.

## Decisions

- **The snapshot lives in the session, next to the parts.** `system_context_parts.note_sections` stays the note text of the system text. The new `announced_notes` field holds what the model has been told (the snapshot plus every change announced in the history). At send time the freshly built effective notes are compared with `announced_notes`; a difference appends one history entry. No change events are needed.
- **Confirmed update: only the target's section moves, to the told text.** The `<note_update_result>` entry already carries the new text, so only the target's section of `announced_notes` is replaced, by that text (removed if it is blank), not by a fresh read of the store: an edit made right after the approval then still differs and is announced. A change of another section (a group note edited meanwhile) that the model has not seen stays different from `announced_notes` and is announced with the next message. Sections the model knew that no longer exist are kept until their removal is announced.
- **One lock for "what the model was told".** The lock of `announced_notes` is held across each change of the record together with its history change: reading the current notes and announcing them, pushing an update result and recording it, the reload on disconnect, and "new chat" (reset and history clearing). Otherwise a note read before an approved update could be appended behind its result, or "new chat" could drop an entry that stays recorded.
- **Failed lookup: announce again rather than lose.** If the stored notes cannot be read after an approved update, the told text is recorded all the same; the read only orders a section the model did not know. If the target's name cannot be read, the recorded label matches no stored section, so the next message announces the current notes once more.
- **The result text is redacted and fenced.** The note in `<note_update_result>` is now the only carrier of the text after an update, so it goes through the same path as the system prompt notes: redact, then fence (Spec 0039, ADR 0034), and the untrusted-content flag is set.
- **A request without a new user text announces in front of the last one.** That is a retry, or the follow-up for an injected message that was never sent. A resend requires the last history entry to be the user text, and an entry appended behind it would refuse the next retry. So the note-change entry is inserted before the trailing user text (in memory only; stored behind the user text it would make a restored chat unretryable). Messages queued behind a resend are fresh turns and append normally.
- **Out-of-date note entries are neutralised, not dropped.** A stored `<note_change>` or `<note_update_result>` says it replaces the notes of the system prompt. Where the system text gets the current notes while such entries are read again (resume, the request for a note suggestion on disconnect), their text is replaced by a notice without note text, in the outgoing request only. The transcript and the stored chat are unchanged, and the order and number of entries stay. The session records how many leading history entries are outdated (`outdated_note_prefix`); rewriting the history in memory was rejected because the transcript of a resumed chat is shown from it. The input of the rolling summary is treated the same way, because the summary is stored and read again on resume and the system text holds the notes after a compaction. Rejected: marking the notes as not announced on the in-memory retry entry (it leaves the case of a note edited while the chat was closed).
- **Ambiguous section labels are announced again.** A label is a display name and two sections can share one; then every section with the target's label gives way to the one told, so the record differs from the stored notes and the next message announces them.
- **New chat resets the record.** The announcement entries leave with the old history, so `announced_notes` goes back to the snapshot in the system text and the next message announces the difference.
- **Where the snapshot is replaced.** On compaction (the history is rewritten anyway; the system text takes over `announced_notes`, not the stored notes), on a new session or a resumed chat (built from the current notes), and by the note reload for the note suggestion on disconnect (the stored notes). The in-place reconnect keeps the history, the AI context and the snapshot, so it does not replace it: notes changed meanwhile are announced with the next message like any other change.

## Consequences

- The model may see a note text a few times in a long chat (snapshot, announcements, update results); the system text itself never changes inside a session, so the cached prefix survives.
- The note text is persisted in the chat history as a redacted, fenced entry (see `THREAT-MODEL.md`).
