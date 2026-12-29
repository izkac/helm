"""Shared parts: folders, the wait for a quiet computer, and drivers for the Quickthorn core and desktop."""
import ctypes,os,subprocess,time,json,shutil,sys
HERE=os.path.dirname(os.path.abspath(__file__)).replace('\\','/')
REPO=os.path.dirname(os.path.dirname(HERE))
_env=lambda k,d:os.environ.get(k,d).replace('\\','/').rstrip('/')
R=_env('QUICKTHORN_SPEED_DATA','S:/hb')                                   # test files; the drive that is measured
RUN=R+'/run'                                                        # everything below it is made and deleted by the tests
WORK=_env('QUICKTHORN_SPEED_WORK',os.environ['LOCALAPPDATA']+'/quickthorn-speed')   # tools, settings, results; must be on another drive than R
BIN=_env('QUICKTHORN_SPEED_BIN',REPO+'/target/release')                   # quickthorn-cli.exe and quickthorn-desktop.exe to measure
ISO,DL=WORK+'/iso',WORK+'/tools'
CRUN=WORK+'/crun'                                                   # source folder for the move between drives
CLI=BIN+'/quickthorn-cli.exe'
def iso(name,mode='safe'):
    d=f'{ISO}/{name}'
    for s in ('queue','local','roam','web'): os.makedirs(f'{d}/{s}',exist_ok=True)
    open(d+'/settings.toml','w').write(f'version = 1\n[ui]\nfirst_run_seen = true\n[performance]\nwrite_mode = "{mode}"\n')
    e=dict(os.environ); e.update(QUICKTHORN_SETTINGS_FILE=d+'/settings.toml',QUICKTHORN_SESSION_FILE=d+'/session.json',QUICKTHORN_QUEUE_DIR=d+'/queue',
      QUICKTHORN_HOTLIST_FILE=d+'/hotlist.toml',QUICKTHORN_CONNECTIONS_FILE=d+'/connections.toml',QUICKTHORN_SAVED_SEARCHES_FILE=d+'/saved.json',
      QUICKTHORN_FOLDER_SUGGESTIONS_FILE=d+'/sugg.toml',LOCALAPPDATA=(d+'/local').replace('/','\\'),APPDATA=(d+'/roam').replace('/','\\'),WEBVIEW2_USER_DATA_FOLDER=d+'/web')
    return e
def vp(p): return '/'+p[0]+p[2:]
class Core:
    def __init__(s,name='core',mode='safe'):
        s.p=subprocess.Popen([CLI,'workspace','--root',R],stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=subprocess.STDOUT,env=iso(name,mode),text=True,encoding='utf8',bufsize=1)
    def do(s,line,mark='query path left'):
        """send a directive, then a cheap query; returns (seconds until the directive's own output, output)"""
        t=time.perf_counter(); s.p.stdin.write(line+'\n'); s.p.stdin.flush()
        o=s.p.stdout.readline(); return time.perf_counter()-t,o
    def close(s):
        s.p.stdin.close(); s.p.wait(20)
def count(d):
    n=b=0; st=[d]
    while st:
        for e in os.scandir(st.pop()):
            if e.is_dir(follow_symlinks=False): st.append(e.path)
            else: n+=1; b+=e.stat(follow_symlinks=False).st_size
    return n,b

def _cpu():
    a=[ctypes.c_ulonglong() for _ in range(3)]; ctypes.windll.kernel32.GetSystemTimes(*map(ctypes.byref,a)); return [x.value for x in a]
def load(sec):
    """share of the whole computer in use over the next sec seconds"""
    i,k,u=_cpu(); time.sleep(sec); I,K,U=_cpu(); return 1-(I-i)/max(1,(K-k)+(U-u))
NOWAIT=os.environ.get('NOWAIT')
def quiet(limit=.2,maxwait=7000):
    if NOWAIT: return -1
    t=time.time(); told=False
    while True:
        x=[load(1),load(1)]
        if max(x)<limit: return round(max(x),2)
        if not told and time.time()-t>20: print('waiting for quiet, load',round(max(x),2),flush=True); told=True
        if time.time()-t>maxwait: raise RuntimeError('never quiet')
        time.sleep(2)
def steady(f,tries=4):
    """run f only when the computer is quiet; repeat when somebody else was busy right after it"""
    for i in range(tries):
        before=quiet(); r=f(); after=min(load(.7),load(.7))
        if after<.3 or NOWAIT: return r,before,round(after,2),i
        print('   disturbed, again; load',round(after,2),r,flush=True)
    raise RuntimeError('always disturbed')

class Desk:
    def __init__(s,dir=R+'/src/flat',mode='safe',name='desk'):
        shutil.rmtree(f'{ISO}/{name}',ignore_errors=True)
        s.p=subprocess.Popen(['node',HERE+'/desk.mjs'],stdin=subprocess.PIPE,stdout=subprocess.PIPE,env=dict(iso(name,mode),QUICKTHORN_SPEED_BIN=BIN,QUICKTHORN_SPEED_ROOTS=json.dumps([vp(RUN)+'/',vp(CRUN)+'/'])),text=True,encoding='utf8',bufsize=1)
        s.info=s('start',dir=dir.replace('/','\\'))
    def __call__(s,op,**k):
        s.p.stdin.write(json.dumps(dict(op=op,**k))+'\n'); s.p.stdin.flush(); r=json.loads(s.p.stdout.readline())
        if not r['ok']: raise RuntimeError(r['error'])
        return r
