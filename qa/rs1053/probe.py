"""All I/O is against the private compositor and a new, synthetic workspace."""
import csv, io, json, os, subprocess as sp, sys, time
from pathlib import Path
from PIL import Image

d=Path(sys.argv[1]); screen=d/"screen.png"
def cmd(*a, data=None):
    return sp.run(a,input=data,stdout=sp.PIPE,stderr=sp.PIPE,check=True,timeout=5).stdout
def keys(*syms): cmd("wtype",*syms)
def pointer(kind,a,b):
    with (d/"pointer.log").open() as ack:
        ack.seek(0,2)
        with os.fdopen(os.open(d/"pointer.input",os.O_WRONLY | os.O_NONBLOCK),"w") as event:
            print(kind,a,b,file=event)
        end=time.monotonic()+2
        while time.monotonic()<end:
            if ack.readline().strip()=="OK": return
            time.sleep(.01)
    raise RuntimeError("no virtual pointer acknowledgement")
def point(x,y): pointer("m",x,y)
def mouse(button):
    pointer("b",button,1)
    pointer("b",button,0)
def words():
    cmd("grim",str(screen))
    raw=cmd("tesseract",str(screen),"stdout","--psm","11","tsv").decode()
    return [(r["text"].strip(), *(int(r[k]) for k in ("left","top","width","height")))
            for r in csv.DictReader(io.StringIO(raw),delimiter="\t") if r.get("text","").strip()]
def new_words(previous):
    return [w for w in words() if not any(
        w[0].casefold()==p[0].casefold() and abs(w[1]-p[1])<5 and abs(w[2]-p[2])<5 for p in previous)]
def box(label, previous=(), limit=9):
    end=time.monotonic()+limit
    while time.monotonic()<end:
        matches=[w for w in new_words(previous) if w[0].casefold()==label.casefold()]
        if len(matches)==1: return matches[0][1:]
    raise RuntimeError("no unambiguous visible label "+label)
def copy_row(previous):
    end=time.monotonic()+8
    while time.monotonic()<end:
        lines=new_words(previous)
        rows=sorted((w[1:] for w in lines if w[0].casefold()=="copy"),key=lambda w:w[1])
        # The stock context menu orders Copy, Copy as HTML and Paste on distinct rows.
        if len(rows)==2 and abs(rows[0][0]-rows[1][0])<10 and 4<=rows[1][1]-rows[0][1]<=45 and any(
            w[0].casefold()=="paste" and abs(w[1]-rows[0][0])<10 and 4<=w[2]-rows[1][1]<=45 for w in lines):
            return rows[0]
    raise RuntimeError("plain Copy row not distinguished from Copy as HTML")
def find_has(marker,y):
    cmd("grim",str(screen))
    with Image.open(screen) as image:
        crop=image.crop((image.width//2,max(0,y-160),image.width,min(image.height,y+55)))
        buf=io.BytesIO()
        crop.resize((crop.width*3,crop.height*3),Image.Resampling.LANCZOS).save(buf,format="PNG")
    raw=cmd("tesseract","stdin","stdout","--psm","6",data=buf.getvalue()).decode().casefold()
    return marker.casefold() in raw.replace("|"," ").split()
def expect_find(marker,y,present):
    end=time.monotonic()+7
    while time.monotonic()<end:
        if find_has(marker,y)==present: return
    raise RuntimeError("Terminal Find did not confirm selected marker" if present else "Terminal Find did not close")
def midpoint(b): return (b[0]+b[2]//2,b[1]+b[3]//2)
def read():
    try: return cmd("wl-paste","--no-newline").decode()
    except (sp.CalledProcessError, sp.TimeoutExpired): return None
def seed(token):
    sp.run(["wl-copy","--type","text/plain"],input=token.encode(),stdout=sp.DEVNULL,stderr=sp.DEVNULL,timeout=5,check=True)
    if read()!=token: raise RuntimeError("Wayland writer/independent reader control failed")
def oracle(expected,sentinel):
    end=time.monotonic()+2; values=[]
    while time.monotonic()<end:
        val=read(); values.append(val)
        if val==expected: return "copied"
        time.sleep(.12)
    kind=lambda v: "sentinel" if v==sentinel else "expected-plus-EOL" if v in (expected+"\n",expected+"\r\n") else "no-reader" if v is None else "empty" if not v else "other"
    report(case="clipboard-observation",values=sorted({kind(v) for v in values}))
    return "unchanged" if values and all(v==sentinel for v in values) else "unexpected"
def report(**fields): print(json.dumps(fields,sort_keys=True),flush=True)
def nodes(n):
    yield n
    for child in n.get("nodes", []) + n.get("floating_nodes", []):
        yield from nodes(child)
def ipc(line):
    if not all(row.get("success") for row in json.loads(cmd("swaymsg","-r",line))):
        raise RuntimeError("private Sway command not accepted")
def ipc_click(x,y,button=1,count=1):
    ipc(f"seat seat0 cursor set {x} {y}")
    for _ in range(count):
        for event in ("press","release"): ipc(f"seat seat0 cursor {event} button{button}")
def dispatched():
    # Only count the target action in this disposable, synthetic RSCode profile; never print the log.
    marker=b"[KeybindingService]: + Invoking command workbench.action.terminal.copySelection."
    return sum(path.read_bytes().count(marker) for path in (d/"user"/"logs").glob("*/window1/renderer.log"))
def menu_dismissed(row):
    end=time.monotonic()+4; clean=0
    while time.monotonic()<end:
        marked=any(w[0].casefold() in ("copy","paste") and abs(w[1]-row[0])<=10 and row[1]-4<=w[2]<=row[1]+100 for w in words())
        clean=0 if marked else clean+1
        if clean==2: return True
    return False
def focused():
    tree=json.loads(cmd("swaymsg","-r","-t","get_tree"))
    return any(n.get("focused") and n.get("app_id")=="com.rokartur.rscode" for n in nodes(tree))
def editor_control(ed):
    file=d/"work"/"Control.txt"
    for via in ("virtual-pointer","sway-ipc"):
        sentinel="OLDEDITOR"; seed(sentinel)
        ipc('[app_id="com.rokartur.rscode"] focus')
        if via=="sway-ipc": ipc_click(*midpoint(ed))
        else: point(*midpoint(ed)); mouse(1)
        if not focused():
            report(case="editor",method=via,focused=False); continue
        before=file.read_text().rstrip("\n")
        keys("-k","End","x","-M","ctrl","-k","s","-m","ctrl")
        end=time.monotonic()+2
        while file.read_text().rstrip("\n")!=before+"x" and time.monotonic()<end: time.sleep(.05)
        disk=file.read_text()
        saved=disk.rstrip("\n")==before+"x"
        # A no-save is not sufficient to conclude copy failed. Only accept an exact synthetic marker.
        if read()!=sentinel:
            report(case="editor",method=via,synthetic_save=saved,clipboard="changed-before-copy"); continue
        keys("-M","ctrl","-k","a","-k","c","-m","ctrl")
        result=oracle(disk,sentinel) if disk.startswith("EDITORCONTROL") else "unexpected"
        report(case="editor",method=via,focused=focused(),synthetic_save=saved,clipboard=result)
        if result=="copied": return True
    return False
def tty_ready():
    ready=d/"pty-ready"
    return ready.is_file() and ready.read_text()=="rs-terminal-tty"
def launch_terminal():
    def stock(): keys("-M","ctrl","-M","shift","-k","grave","-m","shift","-m","ctrl")
    def fixture(): keys("-k","F8")
    def menu():
        # Prefer the visible menubar title, not the panel tab.
        row=[w for w in words() if w[0].casefold()=="terminal" and w[2]<120]
        if len(row)!=1: return
        point(*midpoint(row[0][1:])); mouse(1)
        for _ in range(3):
            labels=words()
            for a in labels:
                if a[0].casefold()!="new": continue
                if any(b[0].casefold()=="terminal" and abs(a[2]-b[2])<8 and 0<=b[1]-a[1]-a[3]<18 for b in labels):
                    point(*midpoint(a[1:])); mouse(1); return
    for name,action in (("stock-chord",stock),("fixture-f8",fixture),("menubar",menu)):
        if not tty_ready():
            action()
            end=time.monotonic()+6
            while not tty_ready() and time.monotonic()<end: time.sleep(.10)
        report(case="terminal-start",method=name,pty=tty_ready())
        if tty_ready():
            box("ALPHACOPY",limit=12); box("BETACOPY",limit=12)
            report(case="terminal-pty",witness="RSCode child interactive bash + two visible markers")
            return
    raise RuntimeError("integrated PTY receipt absent; no terminal copy action tested")
def terminal(label,marker,via):
    s="OLD"+marker; seed(s)
    x,y,w,h=box(marker); cy=y+h//2
    if via=="word-double-click": ipc_click(*midpoint((x,y,w,h)),count=2)
    else:
        point(max(0,x-2),cy); pointer("b",1,1)
        try:
            for n in range(1,6): point(x+w*n//5+2,cy)
        finally: pointer("b",1,0)
    if not focused() or find_has(marker,y): raise RuntimeError("focus or Find baseline not established")
    # Each trial has a unique marker. Find retains the last query when there is no selection.
    keys("-M","ctrl","-k","f","-m","ctrl")
    try:
        try: expect_find(marker,y,True); witnessed=True
        except RuntimeError: witnessed=False
    finally:
        keys("-k","Escape"); expect_find(marker,y,False)
    rect=box(marker,limit=6)
    report(case="terminal-selection",action=label,method=via,find_witness=witnessed)
    if read()!=s: raise RuntimeError("copy happened before invoking the requested action")
    if label=="shortcut":
        before=dispatched()
        keys("-M","ctrl","-M","shift","-k","c","-m","shift","-m","ctrl")
        result=oracle(marker,s); accepted=dispatched()>before
    else:
        prev=words(); ipc_click(*midpoint(rect),button=3)
        row=copy_row(prev); ipc_click(*midpoint(row))
        result=oracle(marker,s); accepted=menu_dismissed(row)
    report(case=label,selected=witnessed,action_receipt=accepted,clipboard=result)
    return result if result=="copied" or (witnessed and accepted) else "unproven"
try:
    # The editor and terminal tests never rely on paste within RSCode.
    ed=box("EDITORCONTROL",limit=45)
    tree=json.loads(cmd("swaymsg","-r","-t","get_tree"))
    if not any(n.get("app_id")=="com.rokartur.rscode" and n.get("visible") for n in nodes(tree)):
        raise RuntimeError("native RSCode Wayland window not verified")
    report(case="platform",compositor="Sway",app_id="com.rokartur.rscode")
    keys("-k","F7") # disposable binding: native keybinding log. May open the Output panel.
    try: editor_ok=editor_control(box("EDITORCONTROL",limit=7))
    except (RuntimeError,sp.SubprocessError,ValueError,OSError) as err:
        editor_ok=False; report(case="editor",verdict="inconclusive",reason=str(err))
    launch_terminal()
    results=[]
    for action,drag,word in (("shortcut","ALPHACOPY","ALPHAWORD"),("menu","BETACOPY","BETAWORD")):
        for via,marker in (("drag",drag),("word-double-click",word)):
            try: result=terminal(action,marker,via)
            except (RuntimeError,sp.SubprocessError,ValueError,OSError) as err:
                report(case=action,method=via,verdict="inconclusive",reason=str(err)); result="unproven"
                keys("-k","Escape")
            if result!="unproven": break
        results.append(result)
    a,b=results
    if not set((a,b))<=set(("copied","unchanged")) or (not editor_ok and (a,b)!=("copied","copied")):
        raise RuntimeError("terminal-specific failure not established; see per-action controls")
    report(verdict="passes-on-sway" if a==b=="copied" else "observed-residual-on-sway")
except (RuntimeError,sp.SubprocessError,ValueError,OSError) as err:
    report(verdict="inconclusive",reason=str(err)); sys.exit(2)
sys.exit(0 if a==b=="copied" else 1)
