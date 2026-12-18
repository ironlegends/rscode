import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';
import Shell from 'gi://Shell';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as UbuntuDock from 'file:///usr/share/gnome-shell/extensions/ubuntu-dock@ubuntu.com/extension.js';

const id = 'com.rokartur.rscode.desktop';
const control = 'org.gnome.Nautilus.desktop';
const folder = 'workspace-rs1134';
const dir = GLib.getenv('RS1134');
const method = GLib.getenv('RS1134_MODE');
const sameSample = (a, b) => a.filesPicked === b.filesPicked && a.rsListed === b.rsListed && a.rsPicked === b.rsPicked &&
    a.rsOwnsTarget === b.rsOwnsTarget && a.originalRetired === b.originalRetired && a.alternate === b.alternate;
function classify(before, early, after) {
    if (!before.stable || !before.rsListed || !before.rsPicked || !before.rsOwnsTarget || !early.stable || !after.stable)
        return 'INCONCLUSIVE baseline or revealed dock observations insufficient';
    if (before.alternate || early.alternate || after.alternate)
        return 'INCONCLUSIVE a different dock entry owns the RSCode window';
    if (early.rsListed !== early.rsPicked || after.rsListed !== after.rsPicked)
        return 'INCONCLUSIVE RSCode dock entry and its on-screen hit target disagree';
    if ([early, after].some(s => s.rsListed && !s.rsOwnsTarget))
        return 'INCONCLUSIVE visible RSCode tile does not represent the target folder window';
    if ([early, after].some(s => !s.rsListed && !s.originalRetired))
        return 'INCONCLUSIVE dock tile absent while the original and target windows coexist';
    if (!after.rsListed && early.rsListed)
        return 'INCONCLUSIVE dock entry present early but missing at the final observation';
    return after.rsListed ? (early.rsListed ? 'NOT_REPRODUCED dock icon present at both settled observations'
        : 'NOT_REPRODUCED dock entry temporarily absent, then recovered')
        : 'REPRODUCED Files visible but RSCode entry and icon absent in both settled observations';
}
const pause = ms => new Promise(done => GLib.timeout_add(GLib.PRIORITY_DEFAULT, ms, () => {
    done();
    return GLib.SOURCE_REMOVE;
}));
function assert(ok, message) {
    if (!ok) throw new Error(message);
}
async function until(check, message, count = 80) {
    for (let i = 0; i < count; i++) {
        const match = check();
        if (match) return match;
        await pause(250);
    }
    throw new Error(message);
}
const dock = () => UbuntuDock.dockManager?.mainDock;
const dockState = () => dock().getDockState?.() ?? dock().dockState;
const appIcons = () => dock().dash.getAppIcons();
const windows = () => global.get_window_actors().map(a => a.meta_window);
const stockPid = pid => {
    try { return GLib.file_read_link(`/proc/${pid}/exe`) === '/usr/share/rscode/rscode'; }
    catch { return false; }
};
const stock = w => stockPid(w.get_pid());
const native = w => w.get_client_type() === Meta.WindowClientType.WAYLAND;
async function focusWindow(w, message) {
    const alreadyFocused = global.display.get_focus_window() === w;
    if (!alreadyFocused) w.activate(global.get_current_time());
    await until(() => global.display.get_focus_window() === w, message, 20);
    return alreadyFocused;
}
const isRSCode = w => native(w) && stock(w);
const toolkitProcessCount = () => {
    // This is a disposable single job; never report command lines, env or window titles.
    const child = Gio.Subprocess.new(['pgrep', '-x', 'rscode'], Gio.SubprocessFlags.STDOUT_PIPE);
    const [, output] = child.communicate_utf8(null, null);
    return (output ?? '').trim().split(/\s+/).filter(pid => /^\d+$/.test(pid) && stockPid(pid)).length;
};
const tracked = w => Shell.WindowTracker.get_default().get_window_app(w)?.get_id();
const info = w => ({seq: w.get_stable_sequence(), pid: w.get_pid(),
    trackedAsRSCode: tracked(w) === id, gtkIdMatches: w.get_gtk_application_id() === 'com.rokartur.rscode', classMatches: w.get_wm_class() === 'com.rokartur.rscode',
    wayland: native(w), focused: global.display.get_focus_window() === w,
    stock: stock(w), workspaceTitle: w.get_title()?.includes(folder) ?? false});
const report = (stage, app) => console.log('RS1134 ' + JSON.stringify({
    stage, shellAppState: app.state, processCount: toolkitProcessCount(),
    windowCount: windows().length, windows: windows().slice(0, 4).map(info),
}));
async function capture(name) {
    const file = Gio.File.new_for_path(`${dir}/${name}.png`);
    const stream = file.replace(null, false, Gio.FileCreateFlags.NONE, null);
    const grab = new Shell.Screenshot();
    await new Promise((ok, fail) => grab.screenshot(false, stream, (_object, res) => {
        try { const [success] = grab.screenshot_finish(res); assert(success, 'screenshot failed'); ok(); }
        catch (error) { fail(error); }
    }));
    stream.close(null);
    assert(file.query_info('standard::size', 0, null).get_size() > 1024, 'empty screenshot');
}
async function scenario() {
    await until(() => dock() && Main.layoutManager.primaryMonitor, 'real Ubuntu Dock or monitor missing');
    const monitor = Main.layoutManager.primaryMonitor;
    const seat = Clutter.get_default_backend().get_default_seat();
    const pointer = seat.create_virtual_device(Clutter.InputDeviceType.POINTER_DEVICE);
    const keyboard = seat.create_virtual_device(Clutter.InputDeviceType.KEYBOARD_DEVICE);
    const motion = x => pointer.notify_absolute_motion(GLib.get_monotonic_time(), monitor.x + x, monitor.y + monitor.height / 2);
    const notifyKey = (key, state) => keyboard.notify_keyval(GLib.get_monotonic_time(), key, state);
    const key = async (value, modifier) => {
        const {PRESSED, RELEASED} = Clutter.KeyState;
        if (modifier) {
            notifyKey(modifier, PRESSED);
            await pause(60); // Deliver the Wayland modifier update before the key.
        }
        notifyKey(value, PRESSED);
        await pause(30);
        notifyKey(value, RELEASED);
        if (modifier) {
            await pause(30);
            notifyKey(modifier, RELEASED);
        }
        await pause(45);
    };
    // The dash model survives an auto-hidden dock. Validate on-screen presence separately with a
    // stage hit test at each actor's centre, including the pinned Files positive control.
    const sample = (target, original) => {
        const items = appIcons(), find = appId => items.find(i => i.app?.get_id() === appId);
        const picked = icon => {
            if (!icon?.mapped) return false;
            const [x, y] = icon.get_transformed_position(), [w, h] = icon.get_transformed_size();
            const cx = Math.floor(x + w / 2), cy = Math.floor(y + h / 2);
            if (w <= 0 || h <= 0 || cx < monitor.x || cy < monitor.y ||
                cx >= monitor.x + monitor.width || cy >= monitor.y + monitor.height) return false;
            const hit = global.stage.get_actor_at_pos(Clutter.PickMode.REACTIVE, cx, cy);
            return !!hit && (hit === icon || icon.contains(hit));
        };
        const tile = find(id);
        const owner = Shell.WindowTracker.get_default().get_window_app(target);
        const alternate = items.some(i => i.app && i.app.get_id() !== id &&
            (i.app === owner || i.app.get_windows()?.includes(target)));
        return {state: dockState() ?? null, filesPicked: picked(find(control)), rsListed: !!tile, rsPicked: picked(tile),
            rsOwnsTarget: !!tile?.app.get_windows()?.includes(target),
            originalRetired: original === target || !windows().includes(original), alternate};
    };
    const observe = async (name, target, original = target) => {
        motion(0);
        let settled = 0, prev = sample(target, original), curr = prev;
        for (let i = 0; i < 24 && settled < 4; i++) {
            await pause(250);
            curr = sample(target, original);
            settled = curr.filesPicked && sameSample(prev, curr) ? settled + 1 : 0;
            prev = curr;
        }
        let shot = true;
        try { await capture(name); } catch { shot = false; }
        const end = sample(target, original), stable = shot && settled >= 4 && sameSample(curr, end);
        console.log('RS1134 ' + JSON.stringify({stage: name, ...end, stable, shot}));
        return {...end, stable};
    };
    // In GNOME 50 Overview contains window clones and hides the real actor group.
    await until(() => !Main.layoutManager._startingUp, 'GNOME desktop startup never finished');
    console.log('RS1134 ' + JSON.stringify({stage: 'desktop', method, overview: Main.overview.visible}));
    Main.overview.hide();
    await until(() => !Main.overview.visible && global.window_group.visible, 'GNOME desktop stayed in Overview');
    assert(!appIcons().some(i => i.app?.get_id() === id), 'RSCode already in the unlaunched dock');
    const app = Shell.AppSystem.get_default().lookup_app(id);
    assert(app?.get_app_info()?.get_executable() === '/usr/share/rscode/rscode', 'official desktop entry missing');
    const launch = () => app.launch(global.get_current_time(), -1, Shell.AppLaunchGpu.APP_PREF);
    assert(launch(), 'GNOME launcher could not start the official desktop entry');
    await pause(4000);
    report('launcher+4s', app);
    if (!windows().find(stock) && toolkitProcessCount() === 0) {
        assert(launch(), 'GNOME launcher retry failed');
        await pause(4000);
        report('launcher-retry+4s', app);
    }
    let before;
    try {
        before = await until(() => windows().find(isRSCode), 'no native RSCode Wayland toplevel');
        await focusWindow(before, 'RSCode Wayland toplevel not focused');
    } finally {
        report('before-dock', app);
    }
    const original = info(before);
    assert(!original.workspaceTitle, 'synthetic folder already open before File menu');
    const baseline = await observe('before', before);
    assert(baseline.stable && baseline.rsListed && baseline.rsPicked && baseline.rsOwnsTarget && !baseline.alternate,
        'initial dock observation is not a usable positive control');
    motion(monitor.width / 2);
    await pause(250);
    assert(global.display.get_focus_window() === before, 'RSCode lost focus before menu');

    const fixturePath = `${GLib.get_home_dir()}/${folder}`;
    let chooser = null;
    if (method === 'cli') {
        // Distinct lower-fidelity path; never counts as a successful File > Open Folder test.
        Gio.Subprocess.new(['/usr/share/rscode/rscode', '-r', fixturePath], Gio.SubprocessFlags.NONE);
    } else {
        const prior = new Set(windows());
        await key(Clutter.KEY_f, Clutter.KEY_Alt_L);
        await pause(350);
        await key(Clutter.KEY_f);
        const candidate = w => !prior.has(w) && native(w) && !stock(w);
        const titleMatches = w => /\b(?:open|select) (?:a )?folder\b/i.test(w.get_title() ?? '');
        try {
            chooser = await until(() => windows().find(w => candidate(w) && titleMatches(w)),
                'File menu: no matching Wayland folder dialog', 60);
        } finally {
            const fresh = windows().filter(candidate);
            console.log('RS1134 ' + JSON.stringify({stage: 'after-file-menu', candidates: fresh.length,
                titleMatches: fresh.some(titleMatches), actorMapped: fresh.some(w => w.get_compositor_private()?.mapped),
                overview: Main.overview.visible}));
        }
        const originallyFocused = await focusWindow(chooser, 'Open Folder dialog did not acquire focus');
        console.log('RS1134 ' + JSON.stringify({stage: 'stock-open-folder', wayland: true, originallyFocused}));
        await key(Clutter.KEY_l, Clutter.KEY_Control_L);
        for (const char of fixturePath) await key(char.codePointAt(0));
        await key(Clutter.KEY_Return);
        await pause(750);
        if (global.display.get_focus_window() === chooser) await key(Clutter.KEY_Return);
    }
    const after = await until(() => {
        const w = global.display.get_focus_window();
        return w && w !== chooser && isRSCode(w) && w.get_pid() === original.pid && w.get_title()?.includes(folder) && w;
    }, 'opening the synthetic folder was not demonstrated', 90);
    const opened = info(after);
    console.log('RS1134 ' + JSON.stringify({stage: 'folder-active', before: original, after: opened,
        sameWindow: original.seq === opened.seq}));
    const early = await observe('after-early', after, before);
    await pause(4000);
    const outcome = await observe('after-late', after, before);
    assert(global.display.get_focus_window() === after && after.get_title()?.includes(folder),
        'folder window not active after observing dock');
    after.delete(global.get_current_time());
    return classify(baseline, early, outcome);
}
export default class Probe extends Extension {
    enable() {
        this.source = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 500, () => {
            this.source = 0;
            scenario().then(result => GLib.file_set_contents(`${dir}/result`, result + '\n')).catch(error =>
                GLib.file_set_contents(`${dir}/result`, 'INCONCLUSIVE ' + error.message + '\n'));
            return GLib.SOURCE_REMOVE;
        });
    }
    disable() { if (this.source) GLib.Source.remove(this.source); }
}
