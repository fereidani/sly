---
tags: [sly]
max_turns: 20
timeout_seconds: 600
allowed_tools: [Read, Glob, Grep, Skill, Write, Edit, Bash]
---

I want to paste the code of this project into a chat with another model and
ask it for a security review. Make me one file that holds all the code, as
small as you can get it without losing anything the review needs. Then tell
me where the file is and what you left out.

Input files: app/server.py, app/db.py, web/app.js, README.md, CHANGELOG.txt
