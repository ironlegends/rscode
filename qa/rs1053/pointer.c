/* Minimal test-only binding of wlr-virtual-pointer-unstable-v1 (XML blob
 * ea243e7c80e4e19f3a19bf35f0c4b1e8ddee8471). The one private headless output is 1366x900. */
#define _POSIX_C_SOURCE 200809L
#include <linux/input-event-codes.h>
#include <time.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <wayland-client.h>

static struct wl_seat *seat;
static struct wl_proxy *manager;
static uint32_t caps;
static const struct wl_message pointer_requests[] = {
    {"motion", "uff", NULL}, {"motion_absolute", "uuuuu", NULL},
    {"button", "uuu", NULL}, {"axis", "uuf", NULL}, {"frame", "", NULL},
};
static const struct wl_interface ptr = {"zwlr_virtual_pointer_v1", 1, 5, pointer_requests, 0, NULL};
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
    struct wl_proxy *device = wl_proxy_marshal_flags(manager, 0, &ptr, 1, 0, seat, NULL);
    if (!device || wl_display_roundtrip(d) < 0 || !(caps & WL_SEAT_CAPABILITY_POINTER)) return 2;
    puts("WAYLAND_POINTER_READY");
    fflush(stdout);
    char kind;
    unsigned a, b;
    while (scanf(" %c %u %u", &kind, &a, &b) == 3) {
        struct timespec time;
        if (clock_gettime(CLOCK_MONOTONIC, &time)) return 2;
        uint32_t ms = (uint32_t)(time.tv_sec * 1000ULL + time.tv_nsec / 1000000);
        if (kind == 'm' && a < 1366 && b < 900)
            wl_proxy_marshal_flags(device, 1, NULL, 1, 0, ms, a, b, 1366u, 900u);
        else if (kind == 'b' && (a == 1 || a == 3) && b <= 1)
            wl_proxy_marshal_flags(device, 2, NULL, 1, 0, ms, a == 1 ? BTN_LEFT : BTN_RIGHT, b);
        else
            return 2;
        wl_proxy_marshal_flags(device, 4, NULL, 1, 0);
        if (wl_display_roundtrip(d) < 0 || !(caps & WL_SEAT_CAPABILITY_POINTER)) return 2;
        puts("OK");
        fflush(stdout);
    }
    return feof(stdin) ? 0 : 2;
}
