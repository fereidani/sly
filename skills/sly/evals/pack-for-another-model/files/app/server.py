"""HTTP handlers for the notes service.

Each handler reads a request, checks it, and talks to the db module.
"""

import json

from app import db

# Notes longer than this are rejected before they reach the database.
MAX_NOTE_LENGTH = 2000


def get_note(request):
    """Return one note as JSON.

    The note id comes from the query string.
    """
    note_id = request.args.get("id", "")
    # Ids are numeric; reject anything else early.
    if not note_id.isdigit():
        return 400, json.dumps({"error": "bad id"})
    note = db.find_note(int(note_id))
    if note is None:
        return 404, json.dumps({"error": "not found"})
    return 200, json.dumps(note)


def create_note(request):
    """Store a new note for the signed-in user."""
    body = request.json()
    text = body.get("text", "")
    # Keep the limit in one place so the client can show it.
    if len(text) > MAX_NOTE_LENGTH:
        return 413, json.dumps({"error": "too long"})
    note_id = db.insert_note(request.user_id, text)
    return 201, json.dumps({"id": note_id})
