/*
 * Client code for the notes page.
 * Shows a note and posts new ones.
 */

// Escape text before it goes into the page.
function escapeHtml(text) {
  const div = document.createElement("div");
  div.textContent = text;
  return div.innerHTML;
}

async function loadNote(id) {
  // The server answers with the note or an error object.
  const res = await fetch(`/notes?id=${encodeURIComponent(id)}`);
  const note = await res.json();
  document.getElementById("note").innerHTML = escapeHtml(note.text || "");
}

async function saveNote(text) {
  /* The server reads the user from the session cookie. */
  await fetch("/notes", { method: "POST", body: JSON.stringify({ text }) });
}
