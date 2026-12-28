// What the reports add up to. The database does the sums: a page never reads single reports.

const day = (back) => new Date(Date.now() - back * 86_400_000).toISOString().slice(0, 10);

/** Ends of the ranges of the wait before the first word, in seconds. */
const WAITS = [1, 2, 3, 5, 8, 13, 21, 34, 60];

/** The middle of what was counted by range, as if spread evenly in each. */
export function median(counts, ends = WAITS) {
  const half = counts.reduce((sum, own) => sum + own, 0) / 2;
  if (half === 0) return null;
  let before = 0;
  for (const [at, own] of counts.entries()) {
    if (before + own >= half) {
      const start = at === 0 ? 0 : ends[at - 1];
      return start + ((half - before) / own) * (ends[at] - start);
    }
    before += own;
  }
  return ends.at(-1);
}

/** Reports come the day after, so the last days are those before today. */
export async function sums(db, tab, days) {
  const [from, to, before] = [day(days), day(1), day(days * 2)];
  const ask = (text, ...given) => db.prepare(text).bind(...given);
  const last = "day BETWEEN ?1 AND ?2";
  const each = (name) => `FROM report r, json_each(r.body,'$.${name}') e WHERE ${last}`;
  const own = (name) => `json_extract(e.value,'$.${name}')`;
  const failures = (limit) =>
    ask(
      `WITH f AS (
        SELECT mac,day,version,${own("provider")} who,${own("kind")} kind,${own("count")} n FROM report r, json_each(r.body,'$.failures') e WHERE day BETWEEN ?3 AND ?2
        UNION ALL
        SELECT r.mac,r.day,r.version,${own("name")},'extension.'||k.key,k.value FROM report r, json_each(r.body,'$.extensions') e, json_each(e.value,'$.reasons') k WHERE r.day BETWEEN ?3 AND ?2)
      SELECT who,kind,count(DISTINCT CASE WHEN day>=?1 THEN mac END) people,sum(CASE WHEN day>=?1 THEN n ELSE 0 END) count,
        sum(CASE WHEN day<?1 THEN n ELSE 0 END) before,
        (SELECT count(*) FROM report WHERE day BETWEEN ?1 AND ?2) now,(SELECT count(*) FROM report WHERE day>=?3 AND day<?1) then_,
        (SELECT group_concat(version,' ') FROM (SELECT DISTINCT version FROM f g WHERE g.who=f.who AND g.kind=f.kind)) versions
      FROM f GROUP BY who,kind HAVING count>0 ORDER BY people DESC,count DESC LIMIT ${limit}`,
      from, to, before,
    );
  const extensions = (limit) =>
    ask(`SELECT ${own("name")} name,${own("kind")} kind,count(DISTINCT mac) people,sum(${own("calls")}) calls,sum(${own("failures")}) failures ${each("extensions")} GROUP BY 1,2 ORDER BY people DESC,calls DESC LIMIT ${limit}`, from, to);
  // Of each computer, the version of its last day.
  const versions = ask(`SELECT version,count(*) people FROM (SELECT mac,version,max(day) FROM report WHERE ${last} GROUP BY mac) GROUP BY version`, from, to);
  const asked = {
    "": [
      ask(`SELECT day,count(*) people FROM report WHERE ${last} GROUP BY day`, from, to),
      ask("SELECT count(*) people FROM mac WHERE first BETWEEN ?1 AND ?2", from, to),
      // Only those who had a week to come back.
      ask("SELECT count(*) people,coalesce(sum(EXISTS (SELECT 1 FROM report r WHERE r.mac=m.mac AND r.day>=date(m.first,'+7 day'))),0) back FROM mac m WHERE first BETWEEN ?1 AND date(?2,'-7 day')", from, to),
      ask(`SELECT coalesce(sum(json_extract(body,'$.replies.finished')),0) finished,coalesce(sum(json_extract(body,'$.replies.failed')),0) failed FROM report WHERE ${last}`, from, to),
      ask(`SELECT w.key at,sum(w.value) count FROM report r, json_each(r.body,'$.models') e, json_each(e.value,'$.waits') w WHERE r.day BETWEEN ?1 AND ?2 GROUP BY w.key ORDER BY w.key`, from, to),
      ask(`SELECT ${own("provider")} name,sum(${own("replies")}) count ${each("models")} GROUP BY 1 ORDER BY count DESC`, from, to),
      failures(5),
      extensions(4),
      versions,
    ],
    echecs: [failures(200)],
    extensions: [extensions(200)],
    versions: [
      versions,
      ask(`SELECT json_extract(body,'$.system') name,count(DISTINCT mac) people FROM report WHERE ${last} GROUP BY 1 ORDER BY people DESC LIMIT 20`, from, to),
      ask(`SELECT ${own("provider")} provider,${own("model")} model,count(DISTINCT mac) people,sum(${own("calls")}) calls ${each("models")} GROUP BY 1,2 ORDER BY people DESC,calls DESC LIMIT 60`, from, to),
    ],
  };
  const found = (await db.batch(asked[tab])).map((own) => own.results);
  return { from, to, found };
}
