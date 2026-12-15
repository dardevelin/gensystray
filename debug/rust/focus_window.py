# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2016 - 2026  Darcy Bras da Silva
"""A window with the keyboard, as on a desktop in use, for the key check of desktop_test.sh.

It writes every key it gets, one a line, to the file named by its argument. While a menu is
open, the menu must get the keys: the file stays empty.
"""

import sys

import gi

gi.require_version("Gtk", "3.0")
from gi.repository import Gtk  # noqa: E402

out = open(sys.argv[1], "a", buffering=1)


def on_key(_widget, event):
    out.write(f"{event.string or event.keyval}\n")
    return False


window = Gtk.Window(title="focus")
window.set_default_size(200, 100)
window.connect("key-press-event", on_key)
window.connect("destroy", Gtk.main_quit)
window.show_all()
Gtk.main()
