---
name: review
description: Review a change for regressions and missing checks.
---

Read the diff and the nearest callers. For each changed behavior identify a concrete input, expected output and failure path. Check tests that exercise those boundaries. Report only reproducible findings ordered by impact, include the location and a minimal fix. State what could not be verified.
