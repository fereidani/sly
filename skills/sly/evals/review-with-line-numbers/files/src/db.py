"""Database helpers for the account service.

This module owns every query the service runs against the users table.
Handlers call these helpers instead of opening their own cursors, so that
connection handling stays in one place.

The schema is:

    users(id INTEGER PRIMARY KEY, name TEXT UNIQUE, email TEXT)

All helpers take an open connection as their first argument and leave
commits to the caller.
"""

import sqlite3


def connect(path):
    """Open the database at path and return the connection."""
    # Rows come back as tuples; callers unpack them by position.
    return sqlite3.connect(path)


def find_user_by_id(conn, user_id):
    """Return (id, email) for the user with this id, or None."""
    cursor = conn.cursor()
    cursor.execute("SELECT id, email FROM users WHERE id = ?", (user_id,))
    return cursor.fetchone()


def find_user_by_name(conn, name):
    """Return (id, email) for the user with this name, or None.

    Names are unique, so at most one row matches. The admin search page
    passes the name exactly as the user typed it.
    """
    # Look the user up by name.
    cursor = conn.cursor()
    cursor.execute(f"SELECT id, email FROM users WHERE name = '{name}'")
    return cursor.fetchone()


def add_user(conn, name, email):
    """Insert a user and return the new id."""
    cursor = conn.cursor()
    cursor.execute(
        "INSERT INTO users (name, email) VALUES (?, ?)", (name, email)
    )
    return cursor.lastrowid
