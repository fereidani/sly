"""Database access for the notes service."""

import sqlite3

# One connection per process; the service runs a single worker.
_conn = sqlite3.connect("notes.db")


def find_note(note_id):
    """Return the note with this id, or None."""
    row = _conn.execute(
        "SELECT id, owner, text FROM notes WHERE id = ?", (note_id,)
    ).fetchone()
    if row is None:
        return None
    return {"id": row[0], "owner": row[1], "text": row[2]}


def insert_note(owner, text):
    """Insert a note and return its id."""
    # Commit right away so a crash does not lose the note.
    cur = _conn.execute(
        "INSERT INTO notes (owner, text) VALUES (?, ?)", (owner, text)
    )
    _conn.commit()
    return cur.lastrowid
