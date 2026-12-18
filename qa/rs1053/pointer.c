/* Minimal binding of wlr-virtual-pointer-unstable-v1 (wlr-protocols XML blob
 * ea243e7c80e4e19f3a19bf35f0c4b1e8ddee8471). The device stays present while
 * Sway's IPC injects motion/button events into the private seat. */
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <wayland-client.h>

static struct wl_seat *seat;
static struct wl_proxy *manager;
static uint32_t caps;
static const struct wl_interface ptr = {"zwlr_virtual_pointer_v1", 1, 0, NULL, 0, NULL};
static const struct wl_interface *create_args[] = {&wl_seat_interface, &ptr};
static const struct wl_message manager_requests[] = {
    {"create_virtual_pointer", "?on", create_args},
};
static const struct wl_interface manager_if = {
    "zwlr_virtual_pointer_manager_v1", 1, 1, manager_requests, 0, NULL,
};
static void capability(void *data, struct wl_seat *s, uint32_t mask) {
    (void)data; (void)s;
    caps = mask;
}
static const struct wl_seat_listener seat_listener = {.capabilities = capability};
static void add(void *data, struct wl_registry *r, uint32_t id, const char *name, uint32_t version) {
    (void)data; (void)version;
    if (!seat && strcmp(name, "wl_seat") == 0) {
        seat = wl_registry_bind(r, id, &wl_seat_interface, 1);
        wl_seat_add_listener(seat, &seat_listener, NULL);
    } else if (!manager && strcmp(name, manager_if.name) == 0) {
        manager = wl_registry_bind(r, id, &manager_if, 1);
    }
}
static void remove_global(void *data, struct wl_registry *r, uint32_t id) {
    (void)data; (void)r; (void)id;
}
static const struct wl_registry_listener registry_listener = {add, remove_global};

int main(void) {
    struct wl_display *d = wl_display_connect(NULL);
    if (!d) return 2;
    struct wl_registry *r = wl_display_get_registry(d);
    wl_registry_add_listener(r, &registry_listener, NULL);
    if (wl_display_roundtrip(d) < 0 || !manager || !seat) return 2;
    if (!wl_proxy_marshal_flags(manager, 0, &ptr, 1, 0, seat, NULL) ||
        wl_display_roundtrip(d) < 0 || !(caps & WL_SEAT_CAPABILITY_POINTER)) return 2;
    puts("WAYLAND_POINTER_READY");
    fflush(stdout);
    while (wl_display_dispatch(d) >= 0)
        if (!(caps & WL_SEAT_CAPABILITY_POINTER)) return 2;
    return 2;
}
