---
type: llm
focus: trace
weight: 1
---

REVIEW.md flags the SQL injection in src/db.py, where the query is built with
an f-string from the name argument.
