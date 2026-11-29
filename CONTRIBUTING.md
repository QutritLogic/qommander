# Contributing to Qommander

Bug reports, ideas and changes are welcome. For a bug, open an issue with what you did, what you expected and
what happened, and your distribution and desktop. For a bigger change, open an issue first so we can agree on
the approach before you put the work in.

## Sending a change

- Keep a pull request to one change, and say in it what it changes and why.
- Run `cargo test` and `cargo clippy` before sending; after JavaScript changes also `node --check ui/app.js`.
- When a change shows in the app, update the user guide (`docs/user-guide.typ`) as well.

## Sign your commits (Developer Certificate of Origin)

Qommander is under the GNU GPL v3 or later, and your contributions are too. To make sure every change can be
shared under it, each commit must be signed off under the
[Developer Certificate of Origin 1.1](https://developercertificate.org/), which says, in short, that you wrote
the change or otherwise have the right to submit it under the project's licence:

```
Developer Certificate of Origin
Version 1.1

Copyright (C) 2004, 2006 The Linux Foundation and its contributors.

Everyone is permitted to copy and distribute verbatim copies of this
license document, but changing it is not allowed.


Developer's Certificate of Origin 1.1

By making a contribution to this project, I certify that:

(a) The contribution was created in whole or in part by me and I
    have the right to submit it under the open source license
    indicated in the file; or

(b) The contribution is based upon previous work that, to the best
    of my knowledge, is covered under an appropriate open source
    license and I have the right under that license to submit that
    work with modifications, whether created in whole or in part
    by me, under the same open source license (unless I am
    permitted to submit under a different license), as indicated
    in the file; or

(c) The contribution was provided directly to me by some other
    person who certified (a), (b) or (c) and I have not modified
    it.

(d) I understand and agree that this project and the contribution
    are public and that a record of the contribution (including all
    personal information I submit with it, including my sign-off) is
    maintained indefinitely and may be redistributed consistent with
    this project or the open source license(s) involved.
```

Sign off by adding this line to each commit message, with your real name or the name you are known by:

```
Signed-off-by: Your Name <you@example.com>
```

`git commit -s` adds it for you.

## The name

A changed version you share with others needs a name and icon of its own; see `TRADEMARKS.md`.
