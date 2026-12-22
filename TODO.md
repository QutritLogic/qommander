# TODO

Planned work that isn't started yet. Each item says what it's for and what is known so far.

## Verify skipped files

A file left alone because it is already there (skipped, or found complete by Resume) is taken on
trust. With verification on, offer to compare it with the source, so a repeated or interrupted
backup also tells whether what was there before is good.

- `copy_file_entry` in `src/transfer.rs` records these as `skipped` or `complete` without reading
  them. `hash_file` already hashes a file on either side.
- A file skipped by a rule such as "overwrite older" may rightly differ from the source: say that
  it differs, don't count it as a failure without asking.
- The list's Verified filter, the job summary and Save checksums should take these in.
- The extra reading must stay out of the copy speed (it belongs to the verification's clock).

## Speed limit

Cap how fast a transfer goes, so a large copy doesn't take the whole link to a NAS.

- Per job, set in the Transfers window while it runs; perhaps a default in Preferences.
- The copy loops in `src/transfer.rs` (`copy_file`, `copy_by_kernel`) are where to pace. The kernel
  copy moves 8 MB at a time, so it needs smaller steps at low limits. Decide whether reading back
  to verify is capped too.
- Pause, cancel and Skip file must still answer at once while waiting.
