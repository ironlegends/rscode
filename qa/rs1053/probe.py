"""All I/O is against the private compositor and a new, synthetic workspace."""
import csv, io, json, subprocess as sp, sys, time
from pathlib import Path
from PIL import Image, ImageChops

d=Path(sys.argv[1]); screen=d/"screen.png"
def cmd(*a, data=None):
    return sp.run(a,input=data,stdout=sp.PIPE,stderr=sp.PIPE,check=True,timeout=5).stdout
def keys(*syms): cmd("wtype",*syms)
def sm(command):
    if not all(i.get("success") for i in json.loads(cmd("swaymsg","-r",command))):
        raise RuntimeError("private pointer command rejected")
def point(x,y): sm(f"seat seat0 cursor set {x} {y}")
def mouse(button):
    for op in ("press","release"): sm(f"seat seat0 cursor {op} button{button}")
def snap():
    cmd("grim",str(screen))
    with Image.open(screen) as im: return im.convert("RGB")
def words():
    snap()
    raw=cmd("tesseract",str(screen),"stdout","--psm","11","tsv").decode()
    return [(r["text"].strip(), *(int(r[k]) for k in ("left","top","width","height")))
            for r in csv.DictReader(io.StringIO(raw),delimiter="\t") if r.get("text","").strip()]
def box(label, previous=(), limit=9, min_y=0):
    end=time.monotonic()+limit
    while time.monotonic()<end:
        matches=[w for w in words() if w[2]>=min_y and w[0].casefold()==label.casefold() and
                 not any(w[0].casefold()==p[0].casefold() and abs(w[1]-p[1])<5 and abs(w[2]-p[2])<5 for p in previous)]
        if len(matches)==1: return matches[0][1:]
    raise RuntimeError("no unambiguous visible label "+label)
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
    return "unchanged" if values and all(v==sentinel for v in values) else "unexpected"
def report(**fields): print(json.dumps(fields,sort_keys=True),flush=True)
def marked(a,b,rect):
    x,y,w,h=rect
    delta=ImageChops.difference(a.crop((x,y,x+w,y+h)),b.crop((x,y,x+w,y+h)))
    changed=sum(max(px)>=32 for px in delta.getdata()) / max(1,w*h)
    if changed < .20: raise RuntimeError("no visible proof of mouse selection")
    return round(changed,2)
def nodes(n):
    yield n
    for child in n.get("nodes", []) + n.get("floating_nodes", []):
        yield from nodes(child)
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
def terminal(label,marker):
    s="OLD"+marker; seed(s)
    b=box(marker); x,y,w,h=b; cy=y+h//2
    point(x,cy); before=snap()
    sm("seat seat0 cursor press button1")
    try:
        for n in range(1,6): point(x+(w-1)*n//5,cy)
    finally: sm("seat seat0 cursor release button1")
    time.sleep(.2); changed=marked(before,snap(),b)
    if read()!=s: raise RuntimeError("copy happened before invoking the requested action")
    if label=="shortcut":
        keys("-M","ctrl","-M","shift","-k","c","-m","shift","-m","ctrl")
    else:
        prev=words(); mouse(3); button=box("Copy",previous=prev); point(*midpoint(button)); mouse(1)
    result=oracle(marker,s); report(case=label,selected=True,changed_pixels=changed,clipboard=result)
    return result
try:
    # The editor and terminal tests never rely on paste within RSCode.
    ed=box("EDITORCONTROL",limit=45)
    tree=json.loads(cmd("swaymsg","-r","-t","get_tree"))
    if not any(n.get("app_id")=="com.rokartur.rscode" and n.get("visible") for n in nodes(tree)):
        raise RuntimeError("native RSCode Wayland window not verified")
    report(case="platform",compositor="Sway",app_id="com.rokartur.rscode")
    point(*midpoint(ed)); mouse(1); seed("OLDEDITOR")
    keys("-M","ctrl","-k","a","-k","c","-m","ctrl")
    if oracle("EDITORCONTROL","OLDEDITOR")!="copied": raise RuntimeError("editor external clipboard control failed")
    report(case="editor",clipboard="copied")
    launch_terminal()
    a=terminal("shortcut","ALPHACOPY")
    b=terminal("menu","BETACOPY")
    if "unexpected" in (a,b): raise RuntimeError("unexpected content, not sufficient to diagnose")
    report(verdict="passes-on-sway" if a==b=="copied" else "observed-residual-on-sway")
except (RuntimeError,sp.SubprocessError,ValueError,OSError) as err:
    report(verdict="inconclusive",reason=str(err)); sys.exit(2)
sys.exit(0 if a==b=="copied" else 1)
