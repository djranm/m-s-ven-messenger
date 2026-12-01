#include "idle_monitor.h"

#include <gtk/gtk.h>

#include <cstring>

#ifdef MSV_HAVE_WAYLAND_IDLE
#include <gdk/gdkwayland.h>
#include <wayland-client.h>

#include "ext-idle-notify-v1-client-protocol.h"
#endif

// OS-wide idle time. Backends are tried in this order; the first that answers
// is kept, one that fails for good (not supported, no such service) is
// skipped from then on:
//  1. org.freedesktop.ScreenSaver.GetSessionIdleTime (KDE on X11, others).
//     KDE Plasma's Wayland session answers NotSupported.
//  2. org.gnome.Mutter.IdleMonitor GetIdletime (GNOME, X11 and Wayland).
//  3. The Wayland ext-idle-notify-v1 protocol (KWin, wlroots compositors):
//     a notification with a short timeout tells when input stopped.
// If none works the channel returns null and the app falls back to input in
// its own window. Everything runs on the GTK main thread and lives for the
// whole process.

namespace {

enum Backend { kScreenSaver = 0, kMutter = 1, kWayland = 2, kBackendCount = 3 };

#ifdef MSV_HAVE_WAYLAND_IDLE
// Wayland: report idle after this much time without input; the idle time is
// then this plus the time since the `idled` event.
constexpr uint32_t kWaylandTimeoutMs = 5000;
#endif

struct IdleMonitor {
  FlMethodChannel* channel = nullptr;
  bool disabled[kBackendCount] = {false, false, false};
  int chosen = -1;
  bool logged = false;

#ifdef MSV_HAVE_WAYLAND_IDLE
  bool wl_tried = false;
  struct ext_idle_notifier_v1* notifier = nullptr;
  uint32_t notifier_version = 0;
  struct ext_idle_notification_v1* notification = nullptr;
  bool wl_idle = false;
  gint64 wl_idle_since_us = 0;
#endif
};

IdleMonitor* g_monitor = nullptr;

struct Query {
  FlMethodCall* call;
  int stage;
};

void run_query(Query* q);

void respond(Query* q, gint64 seconds, int backend) {
  IdleMonitor* m = g_monitor;
  if (backend >= 0) m->chosen = backend;
  static const char* names[] = {"org.freedesktop.ScreenSaver",
                                "org.gnome.Mutter.IdleMonitor",
                                "wayland ext-idle-notify-v1"};
  if (backend >= 0) {
    // Every poll, with G_MESSAGES_DEBUG=all.
    g_debug("idle monitor: %s: idle %" G_GINT64_FORMAT " s", names[backend],
            seconds);
  }
  if (!m->logged) {
    m->logged = true;
    if (backend >= 0) {
      g_message("idle monitor: using %s (idle %" G_GINT64_FORMAT " s)",
                names[backend], seconds);
    } else {
      g_message("idle monitor: no OS-wide idle source");
    }
  }
  g_autoptr(FlValue) value =
      backend >= 0 ? fl_value_new_int(seconds) : fl_value_new_null();
  g_autoptr(GError) error = nullptr;
  if (!fl_method_call_respond_success(q->call, value, &error)) {
    g_warning("idle monitor: failed to respond: %s", error->message);
  }
  g_object_unref(q->call);
  g_free(q);
}

// Errors that won't go away by retrying: the service or method isn't there.
bool is_permanent(const GError* error) {
  if (error->domain == G_IO_ERROR) {
    return error->code != G_IO_ERROR_TIMED_OUT &&
           error->code != G_IO_ERROR_CANCELLED;
  }
  if (error->domain == G_DBUS_ERROR) {
    return error->code != G_DBUS_ERROR_TIMEOUT &&
           error->code != G_DBUS_ERROR_NO_REPLY &&
           error->code != G_DBUS_ERROR_TIMED_OUT;
  }
  return true;
}

void on_dbus_reply(GObject* source, GAsyncResult* result, gpointer user_data) {
  Query* q = static_cast<Query*>(user_data);
  g_autoptr(GError) error = nullptr;
  g_autoptr(GVariant) reply =
      g_dbus_connection_call_finish(G_DBUS_CONNECTION(source), result, &error);
  if (reply != nullptr) {
    guint64 ms = 0;
    if (q->stage == kScreenSaver &&
        g_variant_is_of_type(reply, G_VARIANT_TYPE("(u)"))) {
      guint32 v = 0;
      g_variant_get(reply, "(u)", &v);
      ms = v;
    } else if (q->stage == kMutter &&
               g_variant_is_of_type(reply, G_VARIANT_TYPE("(t)"))) {
      g_variant_get(reply, "(t)", &ms);
    } else {
      g_warning("idle monitor: unexpected reply type %s",
                g_variant_get_type_string(reply));
      g_monitor->disabled[q->stage] = true;
      q->stage++;
      run_query(q);
      return;
    }
    respond(q, static_cast<gint64>(ms / 1000), q->stage);
    return;
  }
  if (!g_monitor->logged) {
    g_message("idle monitor: %s unavailable: %s",
              q->stage == kScreenSaver ? "org.freedesktop.ScreenSaver"
                                       : "org.gnome.Mutter.IdleMonitor",
              error->message);
  }
  if (is_permanent(error)) {
    g_monitor->disabled[q->stage] = true;
    if (g_monitor->chosen == q->stage) g_monitor->chosen = -1;
  }
  q->stage++;
  run_query(q);
}

void call_dbus(Query* q, const char* name, const char* path,
               const char* iface, const char* method) {
  g_autoptr(GError) error = nullptr;
  g_autoptr(GDBusConnection) bus =
      g_bus_get_sync(G_BUS_TYPE_SESSION, nullptr, &error);
  if (bus == nullptr) {
    g_monitor->disabled[kScreenSaver] = true;
    g_monitor->disabled[kMutter] = true;
    q->stage = kWayland;
    run_query(q);
    return;
  }
  g_dbus_connection_call(bus, name, path, iface, method, nullptr, nullptr,
                         G_DBUS_CALL_FLAGS_NO_AUTO_START, 2000, nullptr,
                         on_dbus_reply, q);
}

#ifdef MSV_HAVE_WAYLAND_IDLE
void on_idled(void* data, struct ext_idle_notification_v1* n) {
  g_monitor->wl_idle = true;
  g_monitor->wl_idle_since_us =
      g_get_monotonic_time() - static_cast<gint64>(kWaylandTimeoutMs) * 1000;
}

void on_resumed(void* data, struct ext_idle_notification_v1* n) {
  g_monitor->wl_idle = false;
}

const struct ext_idle_notification_v1_listener kNotificationListener = {
    on_idled,
    on_resumed,
};

void on_global(void* data, struct wl_registry* registry, uint32_t name,
               const char* interface, uint32_t version) {
  if (strcmp(interface, ext_idle_notifier_v1_interface.name) == 0 &&
      g_monitor->notifier == nullptr) {
    g_monitor->notifier_version = version < 2 ? version : 2;
    g_monitor->notifier = static_cast<struct ext_idle_notifier_v1*>(
        wl_registry_bind(registry, name, &ext_idle_notifier_v1_interface,
                         g_monitor->notifier_version));
  }
}

void on_global_remove(void* data, struct wl_registry* registry,
                      uint32_t name) {}

const struct wl_registry_listener kRegistryListener = {on_global,
                                                       on_global_remove};

// Binds ext_idle_notifier_v1 on a private queue (so GDK's events aren't
// dispatched from here), then moves the notification to GDK's default queue
// so `idled`/`resumed` are handled as they arrive.
bool wayland_setup() {
  IdleMonitor* m = g_monitor;
  if (m->wl_tried) return m->notification != nullptr;
  m->wl_tried = true;
  GdkDisplay* gdk_display = gdk_display_get_default();
  if (gdk_display == nullptr || !GDK_IS_WAYLAND_DISPLAY(gdk_display)) {
    return false;
  }
  struct wl_display* display =
      gdk_wayland_display_get_wl_display(gdk_display);
  GdkSeat* gdk_seat = gdk_display_get_default_seat(gdk_display);
  struct wl_seat* seat =
      gdk_seat != nullptr ? gdk_wayland_seat_get_wl_seat(gdk_seat) : nullptr;
  if (display == nullptr || seat == nullptr) return false;

  struct wl_event_queue* queue = wl_display_create_queue(display);
  auto* wrapper =
      static_cast<struct wl_display*>(wl_proxy_create_wrapper(display));
  wl_proxy_set_queue(reinterpret_cast<struct wl_proxy*>(wrapper), queue);
  struct wl_registry* registry = wl_display_get_registry(wrapper);
  wl_proxy_wrapper_destroy(wrapper);
  wl_registry_add_listener(registry, &kRegistryListener, nullptr);
  wl_display_roundtrip_queue(display, queue);
  wl_registry_destroy(registry);

  if (m->notifier != nullptr) {
    // Version 2 ignores idle inhibitors (e.g. a playing video): presence is
    // about the user's input, not whether the screen may blank.
    m->notification =
        m->notifier_version >= 2
            ? ext_idle_notifier_v1_get_input_idle_notification(
                  m->notifier, kWaylandTimeoutMs, seat)
            : ext_idle_notifier_v1_get_idle_notification(
                  m->notifier, kWaylandTimeoutMs, seat);
    wl_proxy_set_queue(reinterpret_cast<struct wl_proxy*>(m->notification),
                       nullptr);
    ext_idle_notification_v1_add_listener(m->notification,
                                          &kNotificationListener, nullptr);
    wl_proxy_set_queue(reinterpret_cast<struct wl_proxy*>(m->notifier),
                       nullptr);
    wl_display_flush(display);
  }
  // No proxy uses the private queue any more.
  wl_event_queue_destroy(queue);
  return m->notification != nullptr;
}
#endif

void run_query(Query* q) {
  IdleMonitor* m = g_monitor;
  while (q->stage < kBackendCount && m->disabled[q->stage]) q->stage++;
  switch (q->stage) {
    case kScreenSaver:
      call_dbus(q, "org.freedesktop.ScreenSaver", "/org/freedesktop/ScreenSaver",
                "org.freedesktop.ScreenSaver", "GetSessionIdleTime");
      return;
    case kMutter:
      call_dbus(q, "org.gnome.Mutter.IdleMonitor",
                "/org/gnome/Mutter/IdleMonitor/Core",
                "org.gnome.Mutter.IdleMonitor", "GetIdletime");
      return;
#ifdef MSV_HAVE_WAYLAND_IDLE
    case kWayland:
      if (wayland_setup()) {
        gint64 secs =
            m->wl_idle ? (g_get_monotonic_time() - m->wl_idle_since_us) /
                             G_USEC_PER_SEC
                       : 0;
        respond(q, secs, kWayland);
        return;
      }
      m->disabled[kWayland] = true;
      respond(q, 0, -1);
      return;
#endif
    default:
      respond(q, 0, -1);
      return;
  }
}

void method_call_cb(FlMethodChannel* channel, FlMethodCall* call,
                    gpointer user_data) {
  if (strcmp(fl_method_call_get_name(call), "idleSeconds") != 0) {
    fl_method_call_respond_not_implemented(call, nullptr);
    return;
  }
  Query* q = g_new0(Query, 1);
  q->call = FL_METHOD_CALL(g_object_ref(call));
  // Start with the backend that worked last time.
  q->stage = g_monitor->chosen >= 0 ? g_monitor->chosen : 0;
  run_query(q);
}

}  // namespace

void idle_monitor_register(FlBinaryMessenger* messenger) {
  if (g_monitor == nullptr) g_monitor = new IdleMonitor();
  g_autoptr(FlStandardMethodCodec) codec = fl_standard_method_codec_new();
  g_clear_object(&g_monitor->channel);
  g_monitor->channel = fl_method_channel_new(messenger, "org.msven.msv/idle",
                                             FL_METHOD_CODEC(codec));
  fl_method_channel_set_method_call_handler(g_monitor->channel, method_call_cb,
                                            nullptr, nullptr);
#ifdef MSV_HAVE_WAYLAND_IDLE
  // Start the Wayland notification now so it has seen the user's input by
  // the first poll, should the D-Bus backends turn out to be unavailable.
  wayland_setup();
#endif
}
