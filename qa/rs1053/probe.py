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
        crop=image.crop((image.width//2,max(0,y-82),image.width,min(image.height,y+55)))
        buf=io.BytesIO()
        crop.resize((crop.width*3,crop.height*3),Image.Resampling.LANCZOS).save(buf,format="PNG")
    raw=cmd("tesseract","stdin","stdout","--psm","6",data=buf.getvalue()).decode().casefold()
    return marker.casefold() in raw.split()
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
    return "unchanged" if values and all(v==sentinel for v in values) else "unexpected"
def report(**fields): print(json.dumps(fields,sort_keys=True),flush=True)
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
    x,y,w,h=box(marker); cy=y+h//2
    point(max(0,x-2),cy)
    pointer("b",1,1)
    try:
        for n in range(1,6): point(x+w*n//5+2,cy)
    finally: pointer("b",1,0)
    # Stock Terminal Find seeds its query from selection_text() without using the clipboard.
    if find_has(marker,y): raise RuntimeError("marker already visible in Terminal Find region")
    keys("-M","ctrl","-k","f","-m","ctrl")
    try:
        expect_find(marker,y,True)
    finally:
        keys("-k","Escape")
    expect_find(marker,y,False) # Stock Escape restores terminal focus.
    rect=box(marker,limit=6)
    report(case="terminal-selection",action=label,witness="Terminal Find displayed selected marker")
    if read()!=s: raise RuntimeError("copy happened before invoking the requested action")
    if label=="shortcut":
        keys("-M","ctrl","-M","shift","-k","c","-m","shift","-m","ctrl")
    else:
        point(*midpoint(rect)); prev=words(); mouse(3); point(*midpoint(copy_row(prev))); mouse(1)
    result=oracle(marker,s); report(case=label,selected=True,clipboard=result)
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
    results=[]
    for action,marker in (("shortcut","ALPHACOPY"),("menu","BETACOPY")):
        try:
            results.append(terminal(action,marker))
        except (RuntimeError,sp.SubprocessError,ValueError,OSError) as err:
            report(case=action,verdict="inconclusive",reason=str(err))
            results.append("unexpected")
    a,b=results
    if "unexpected" in (a,b): raise RuntimeError("unexpected content, not sufficient to diagnose")
    report(verdict="passes-on-sway" if a==b=="copied" else "observed-residual-on-sway")
except (RuntimeError,sp.SubprocessError,ValueError,OSError) as err:
    report(verdict="inconclusive",reason=str(err)); sys.exit(2)
sys.exit(0 if a==b=="copied" else 1)
