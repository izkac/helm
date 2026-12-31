"""Another X11 application, as far as the clipboard is concerned.

    clipboardPeer.py formats      print the offered formats as JSON
    clipboardPeer.py own TEXT     put TEXT on the clipboard and keep it until killed
"""
import json
import sys

import gi

gi.require_version("Gdk", "3.0")
gi.require_version("Gtk", "3.0")
from gi.repository import Gdk, Gtk  # noqa: E402

clipboard = Gtk.Clipboard.get(Gdk.SELECTION_CLIPBOARD)
if sys.argv[1] == "formats":
    found, atoms = clipboard.wait_for_targets()
    print(json.dumps([atom.name() for atom in atoms] if found else []))
else:
    clipboard.set_text(sys.argv[2], -1)
    # Serve one round of events first, so "ready" means the server knows.
    while Gtk.events_pending():
        Gtk.main_iteration()
    print("ready", flush=True)
    Gtk.main()
