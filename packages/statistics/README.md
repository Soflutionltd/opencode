# ArcCode statistics

Receives the anonymous daily reports of ArcCode and shows their sums on a private page. Only computers whose user said yes send one, the day after each day ArcCode was used.

- `POST /report` keeps one report for a computer and a day; the same day sent again replaces it. `DELETE /report` erases everything a computer sent. Both are signed with the random name of the computer, of which only the digest is kept.
- `/` is the page. Its password is the secret `PASSWORD` of the Worker.
- A report is refused when it has anything that is not listed in `valid` (`src/index.js`). `packages/core/native/agent/host/src/statistics.rs` writes them: change both together, and the texts of `packages/desktop/plugins/privacy`.
- Reports are erased after 400 days.

The database is Cloudflare D1. `schema.sql` creates its tables and can run again.

To try it, in a copy of this folder without the line `routes` of `wrangler.jsonc`: write `PASSWORD="…"` in `.dev.vars`, run `wrangler d1 execute arccode-stats --local --file schema.sql`, then `wrangler dev --local`.
