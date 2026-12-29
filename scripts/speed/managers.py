"""Drivers for the other file managers: each one works on test folders only, with its own settings folder."""
import re,win32api,win32con,win32console,win32file,win32gui,win32process
from quickthorn import *
W=lambda p:p.replace("/","\\")
# Total Commander: window messages
EXE=(DL+'/tc/TOTALCMD64.EXE').replace('/','\\')
def wins(pid):
    o=[]
    def f(h,_):
        if win32process.GetWindowThreadProcessId(h)[1]==pid and win32gui.IsWindowVisible(h): o.append(h)
        return True
    win32gui.EnumWindows(f,None); return o
def kids(h):
    o=[]
    try: win32gui.EnumChildWindows(h,lambda c,_:o.append(c) or True,None)
    except Exception: pass
    return o
def text(h):
    try:
        b=ctypes.create_unicode_buffer(1024); ctypes.windll.user32.SendMessageTimeoutW(h,win32con.WM_GETTEXT,1024,b,2,1000,None); return b.value
    except Exception: return ''
class TC:
    extra=''
    def __init__(s,a,b):
        d=ISO+'/tc'; os.makedirs(d,exist_ok=True); ini=(d+'/wincmd.ini').replace('/','\\')
        open(ini,'w').write('[Configuration]\nInstallDir='+os.path.dirname(EXE)+'\nFirstTime=0\nFirstTimeIconLib=0\nfirstmnu=1\ntest=0\nUseEverything=0\nShowHiddenSystem=1\nOnlyOnce=0\n'+s.extra)
        t=time.perf_counter()
        s.p=subprocess.Popen([EXE,'/N',f'/i={ini}',f'/f={ini[:-4]}_ftp.ini','/L='+a.replace('/','\\'),'/R='+b.replace('/','\\')],env=dict(os.environ,__COMPAT_LAYER='RunAsInvoker'))
        s.main=None
        while time.perf_counter()-t<15:
            for h in wins(s.p.pid):
                k=win32gui.GetClassName(h)
                if k=='TTOTAL_CMD': s.main=h
                if k=='TNASTYNAGSCREEN':
                    ks=kids(h); n=next((x for x in (text(c) for c in ks) if re.fullmatch(r'[123]',x)),None)
                    bt=next((c for c in ks if text(c).replace('&','')==n and 'Button' in win32gui.GetClassName(c)),None) if n else None
                    if bt: win32gui.PostMessage(bt,win32con.BM_CLICK,0,0); s.nag=time.perf_counter()-t; time.sleep(.3)
            if s.main and not any(win32gui.GetClassName(h)=='TNASTYNAGSCREEN' for h in wins(s.p.pid)): break
            time.sleep(.05)
        s.start=time.perf_counter()-t
    def cm(s,i): win32gui.SendMessage(s.main,win32con.WM_USER+51,i,0)
    def pm(s,i): win32gui.PostMessage(s.main,win32con.WM_USER+51,i,0)
    def close(s): s.pm(24340);
# Double Commander: key presses
DCX=DL+'/dc/doublecmd/doublecmd.exe'
class DC:
    def __init__(s,a,b):
        d=ISO+'/dc'; os.makedirs(d,exist_ok=True); t=time.perf_counter()
        s.p=subprocess.Popen([DCX,'--config-dir='+d.replace('/','\\'),'--no-splash','-L',a.replace('/','\\'),'-R',b.replace('/','\\'),'-P','L']); s.main=None
        while not s.main and time.perf_counter()-t<15:
            for h in wins(s.p.pid):
                if 'Double Commander' in text(h) and win32gui.GetWindowRect(h)[2]>50: s.main=h
            time.sleep(.02)
        s.start=time.perf_counter()-t
class GTI(ctypes.Structure): _fields_=[('cb',ctypes.c_ulong),('fl',ctypes.c_ulong)]+[(n,ctypes.c_void_p) for n in ('act','foc','cap','menu','move','caret')]+[('r',ctypes.c_long*4)]
def foc(h):
    g=GTI(); g.cb=ctypes.sizeof(g); ctypes.windll.user32.GetGUIThreadInfo(win32process.GetWindowThreadProcessId(h)[0],ctypes.byref(g)); return g.foc or g.act or h
def key(h,vk): f=foc(h); win32gui.PostMessage(f,0x100,vk,1); win32gui.PostMessage(f,0x101,vk,0xC0000001)
def cls(h):
    try: return win32gui.GetClassName(h)
    except Exception: return ''
def btn(h,*names):
    for c in kids(h):
        if win32gui.GetClassName(c)=='Button' and win32gui.IsWindowVisible(c) and text(c).replace('&','').strip().lower() in names: return c
def finish(pid,main,done,confirm,t0,timeout=120,trace=None):
    """wait until every dialog is gone and the files are in place; confirm(h) answers follow-up questions"""
    # passive: only lists windows, sends no message to the app except once per new dialog
    first={}
    while time.perf_counter()-t0<timeout:
        W=[h for h in wins(pid) if h!=main]; now=time.perf_counter()
        for h in W:
            if h not in first:
                first[h]=now
                if trace is not None: trace.append((round(now-t0,3),cls(h),win32gui.GetWindowText(h)[:40] if win32gui.IsWindow(h) else ''))
            elif first[h] and now-first[h]>.08:
                first[h]=0
                try: confirm(h)
                except Exception: pass
        if W or not win32gui.IsWindowEnabled(main): time.sleep(.015); continue
        t=now-t0
        if done(): return t
        time.sleep(.05)
    raise RuntimeError('gui timeout')
class TCB(TC):
    def confirm(s,h):
        b=btn(h,'all','yes','ok','da','v redu')
        if b and h not in s.ans: s.ans.add(h); win32gui.PostMessage(b,win32con.BM_CLICK,0,0)
    def run(s,cmd,done,select=True,trace=None):
        if select: s.cm(523); time.sleep(.3)
        s.pm(cmd); t=time.time(); s.ans=set()
        while True:
            W=[h for h in wins(s.p.pid) if h!=s.main]; b=btn(W[0],'ok','yes','da') if W else None
            if b: break
            if time.time()-t>10: raise RuntimeError('no dialog')
            time.sleep(.02)
        time.sleep(.3); s.ans.add(W[0]); t0=time.perf_counter(); win32gui.PostMessage(b,win32con.BM_CLICK,0,0)
        return finish(s.p.pid,s.main,done,s.confirm,t0,trace=trace)
class DCB(DC):
    def run(s,vk,done,trace=None):
        key(s.main,0x6A); time.sleep(.4); key(s.main,vk); t=time.time()
        while not [h for h in wins(s.p.pid) if h!=s.main]:
            if time.time()-t>10: raise RuntimeError('no dialog')
            time.sleep(.02)
        time.sleep(.5); t0=time.perf_counter(); key(s.main,0x0D)
        return finish(s.p.pid,s.main,done,lambda h:None,t0,trace=trace)
# Far Manager: Lua macros
FAR=DL+'/far/Far.exe'
MAC=r'''
Macro { description="bench"; area="Shell"; key="CtrlShiftF12"; flags="RunAfterFARStart"; action=function()
  local op=mf.env("FB_OP"); local out=mf.env("FB_OUT")
  local function w(s) local f=io.open(out,"a"); f:write(s.."\n"); f:close() end
  w("ready "..tostring(Far.UpTime).." "..APanel.ItemCount.." "..APanel.Path.." > "..PPanel.Path)
  if op~="none" then
    Panel.Select(0,1,0); w("sel "..APanel.SelCount)
    if op=="copy" then Keys("F5") elseif op=="move" then Keys("F6") elseif op=="trash" then Keys("F8") elseif op=="delete" then Keys("ShiftDel") end
    w("dlg "..tostring(Area.Dialog).." "..tostring(Object.Title))
    local t=Far.UpTime; local n=0
    repeat Keys("Enter"); n=n+1 until not Area.Dialog or n>5
    w("time "..tostring(Far.UpTime-t).." n="..n.." area="..Area.Current)
  end
  if op~="none" or mf.env("FB_EXIT")=="1" then far.AdvControl("ACTL_QUIT",0) end
end; }
'''
def far(op,a,b,timeout=90):
    d=ISO+'/far'; os.makedirs(d+'/Macros/scripts',exist_ok=True); open(d+'/Macros/scripts/b.lua','w').write(MAC)
    out=d+'/out.txt'; open(out,'w').close()
    si=subprocess.STARTUPINFO(); si.dwFlags=1; si.wShowWindow=4
    e=dict(os.environ,FB_OP=op,FB_OUT=out,FB_EXIT='1')
    t=time.perf_counter()
    p=subprocess.Popen([FAR,'-s',d.replace('/','\\'),'-set:Confirmations.DeleteFolder=false','-set:Confirmations.Exit=false',a.replace('/','\\'),b.replace('/','\\')],env=e,creationflags=0x10,startupinfo=si)
    try: p.wait(timeout)
    except subprocess.TimeoutExpired: p.kill(); return None,open(out).read()
    s=open(out).read(); wall=time.perf_counter()-t
    m=re.search(r'time (\d+)',s); return (int(m[1])/1000 if m else None),s+f'wall {wall:.2f}'
FM=r'''
Macro { description="bench2"; area="Shell"; key="CtrlShiftF11"; flags="RunAfterFARStart"; action=function()
  local op,arg,out=mf.env("FB_OP"),mf.env("FB_ARG"),mf.env("FB_OUT")
  local function w(s) local f=io.open(out,"a"); f:write(tostring(s).."\n"); f:close() end
  if op=="list" then local t=Far.UpTime; Panel.SetPath(0,arg); mf.sleep(1); w("time "..(Far.UpTime-t).." n="..APanel.ItemCount) end
  if op=="find" or op=="content" then
    Keys("AltF7"); if not Area.Dialog then w("no dialog") end
    Keys("CtrlY"); if op=="find" then print(arg) else print("*"); Keys("Tab CtrlY"); print(arg) end
    for i=1,Dlg.ItemCount do local v=tostring(Dlg.GetValue(i,10)); local c=tostring(Dlg.GetValue(i,7)); w("item "..i.." "..v.." | "..c) end
    w("armed"); mf.sleep(150); Keys("Enter"); w("started"); return
  end
  far.AdvControl("ACTL_QUIT",0)
end; }
'''
def far2(op,arg,dir,timeout=75):
    d=ISO+'/far2'; os.makedirs(d+'/Macros/scripts',exist_ok=True); open(d+'/Macros/scripts/b.lua','w').write(FM); out=d+'/out.txt'; open(out,'w').close()
    si=subprocess.STARTUPINFO(); si.dwFlags=1; si.wShowWindow=4
    p=subprocess.Popen([FAR,'-s',W(d),'-set:Confirmations.Exit=false',W(dir),W(dir)],env=dict(os.environ,FB_OP=op,FB_ARG=arg,FB_OUT=out),creationflags=0x10,startupinfo=si)
    try: p.wait(timeout)
    except subprocess.TimeoutExpired: p.kill()
    s=open(out).read(); m=re.search(r'time (\d+)(.*)',s); return (int(m[1])/1000 if m else None),(m[2].strip() if m else s[-400:])
def screen(pid):
    k=ctypes.windll.kernel32; k.FreeConsole()
    if not k.AttachConsole(pid): return ''
    try:
        h=win32file.CreateFile('CONOUT$',0xC0000000,3,None,3,0,None); c=win32console.PyConsoleScreenBufferType(h)
        i=c.GetConsoleScreenBufferInfo(); w=i['Size'].X; y0=i['Window'].Top; n=i['Window'].Bottom-y0+1
        return '\n'.join(c.ReadConsoleOutputCharacter(w,win32console.PyCOORDType(0,y0+y)).rstrip() for y in range(n))
    except Exception as e: return ''
    finally: k.FreeConsole()
def farfind(op,arg,dir,dbg=False):
    d=ISO+'/far2'; os.makedirs(d+'/Macros/scripts',exist_ok=True); open(d+'/Macros/scripts/b.lua','w').write(FM); out=d+'/out.txt'; open(out,'w').close()
    si=subprocess.STARTUPINFO(); si.dwFlags=1; si.wShowWindow=4
    p=subprocess.Popen([FAR,'-s',W(d),W(dir),W(dir)],env=dict(os.environ,FB_OP=op,FB_ARG=arg,FB_OUT=out),creationflags=0x10,startupinfo=si)
    try:
        t0=time.perf_counter()
        while 'armed' not in open(out).read():
            if time.perf_counter()-t0>20: raise RuntimeError('far did not start')
            time.sleep(.005)
        t=time.perf_counter()+.15; x=''
        while time.perf_counter()-t<60:
            x=screen(p.pid); m=re.search(r'[Ff]ound:? *([\d ,.]+) *file',x)
            if re.search(r'\[ ?Cancel ?\]|Search (done|complete)',x) and 'Find file' in x and 'Search for' not in x: return time.perf_counter()-t,(m[0] if m else x[-900:] if dbg else 'done')
            time.sleep(.01)
        return None,x
    finally: p.kill()
def apart(*a):   # own process: reading Far's screen gives up the console and would slow every later command-line tool
    r=subprocess.run([sys.executable,HERE+'/managers.py',*a],capture_output=True,text=True,encoding='utf8'); return tuple(json.loads(r.stdout.splitlines()[-1]))
def tcfind(dir,name='',word=None):
    TC.extra=''; g=TCB(dir,dir); time.sleep(1)
    try:
        g.pm(501); t=time.time(); f=None
        while not f:
            f=next((h for h in wins(g.p.pid) if cls(h)=='TFindFile'),None)
            if time.time()-t>20: raise RuntimeError('no search window')
            time.sleep(.05)
        time.sleep(1); st=lambda h,x:ctypes.windll.user32.SendMessageW(h,win32con.WM_SETTEXT,0,ctypes.c_wchar_p(x)); K=kids(f)
        ed=[c for c in K if cls(c)=='Edit' and win32gui.IsWindowVisible(c)]; assert text(ed[1]).lower()==W(dir).lower(),[text(e) for e in ed]
        st(ed[2],name)
        if word:
            win32gui.SendMessage(next(c for c in K if text(c)=='Find &text:'),win32con.BM_CLICK,0,0); win32gui.SendMessage(next(c for c in K if text(c)=='Cas&e sensitive'),win32con.BM_CLICK,0,0); time.sleep(.2); st(ed[0],word)
        lab=[c for c in K if cls(c)=='Window']; time.sleep(.3)
        t=time.perf_counter(); win32gui.PostMessage(btn(f,'start search'),win32con.BM_CLICK,0,0)
        while time.perf_counter()-t<60:
            for c in lab:
                x=win32gui.GetWindowText(c) or text(c)
                if re.search(r'\d+ files? and',x): return time.perf_counter()-t,x
            time.sleep(.01)
        return None,[text(c) for c in kids(f) if cls(c)=='Window']
    finally: g.p.kill()
# Everything: private index over the test names
EV,ES=DL+'/everything/everything.exe',DL+'/es/es.exe'
def everything():
    d=ISO+'/ev'; os.makedirs(d,exist_ok=True); ini=d+'/Everything.ini'
    f=(R+'/names').replace('/','\\\\')
    open(ini,'w').write('[Everything]\nrun_as_admin=0\nrun_in_background=1\nshow_tray_icon=0\ncheck_for_updates_on_startup=0\nauto_include_fixed_volumes=0\nauto_include_removable_volumes=0\nauto_include_fixed_refs_volumes=0\nntfs_volume_includes=0,0,0\nfolders="%s"\nfolder_monitor_changes=1\nfolder_update_types=0\n'%f)
    t=time.perf_counter(); p=subprocess.Popen([EV,'-config',ini.replace('/','\\'),'-db',(d+'/ev.db').replace('/','\\'),'-startup','-instance','hb'])
    while time.perf_counter()-t<40:
        r=subprocess.run([ES,'-instance','hb','-get-result-count','*.txt'],capture_output=True,text=True)
        if r.returncode==0 and r.stdout.strip().isdigit() and int(r.stdout)>=100000: return p,time.perf_counter()-t
        time.sleep(.2)
    print('last',r); return p,None
if __name__=='__main__': sys.stdout.buffer.write((json.dumps(list(farfind(*sys.argv[1:4])))+'\n').encode())
