"""Token checks for the account service API.

Every request to the admin endpoints carries a bearer token in the
Authorization header. The service compares it with the token stored in
the ADMIN_TOKEN environment variable.

Tokens are long random strings issued by the operations team. They are
rotated by changing the environment variable and restarting the service.
"""

import os

# The header looks like "Bearer <token>".
PREFIX = "Bearer "


def load_admin_token():
    """Return the admin token from the environment."""
    # Fail at startup rather than accept requests with no token set.
    token = os.environ["ADMIN_TOKEN"]
    if not token:
        raise RuntimeError("ADMIN_TOKEN is empty")
    return token


def is_admin(header, admin_token):
    """Return True if the Authorization header holds the admin token.

    A missing or malformed header counts as a failed check.
    """
    if not header or not header.startswith(PREFIX):
        return False
    supplied = header[len(PREFIX):]
    # Compare the supplied token with the stored one.
    return supplied == admin_token
