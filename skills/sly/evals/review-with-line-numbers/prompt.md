---
tags: [sly]
max_turns: 30
timeout_seconds: 900
allowed_tools: [Read, Glob, Grep, Skill, Write, Edit, Bash]
---

Please review the Python code under src/ for security problems. Write your
findings to REVIEW.md, with a file:line location for each one. Do not change
the code. Read the code through sly to keep the context small.

Input files: src/db.py, src/auth.py
