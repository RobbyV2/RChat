#!/usr/bin/env python3
"""A notification server for the Linux desktop smoke run's private session bus."""

import os
from pathlib import Path

import dbus
import dbus.service
from dbus.mainloop.glib import DBusGMainLoop
from gi.repository import GLib

INTERFACE = "org.freedesktop.Notifications"
NOTICE = 97


class Notifications(dbus.service.Object):
    @dbus.service.method(INTERFACE, in_signature="susssasa{sv}i", out_signature="u")
    def Notify(self, app, replace, icon, title, body, actions, hints, timeout):
        if (
            title != "RChat"
            or body != "Select this test notification to return to RChat."
            or "default" not in actions[::2]
        ):
            raise dbus.DBusException("Unexpected notification or missing default action")
        GLib.idle_add(self.ActionInvoked, NOTICE, "default")
        return NOTICE

    @dbus.service.signal(INTERFACE, signature="us")
    def ActionInvoked(self, notice, action):
        pass

    @dbus.service.method(INTERFACE, in_signature="u")
    def CloseNotification(self, notice):
        if notice == NOTICE:
            Path(os.environ["WORK"], "notification-closed").touch()
            self.NotificationClosed(notice, 3)

    @dbus.service.signal(INTERFACE, signature="uu")
    def NotificationClosed(self, notice, reason):
        pass


if __name__ == "__main__":
    DBusGMainLoop(set_as_default=True)
    name = dbus.service.BusName(INTERFACE, dbus.SessionBus(), do_not_queue=True)
    server = Notifications(name, "/org/freedesktop/Notifications")
    GLib.MainLoop().run()
