"""Time one file job with every tool.  python measure.py <job|all> [tool,tool] [rounds]   (see README.md)"""
import glob,itertools,random
from managers import *
from turn import turn
OUT=os.environ.get('QUICKTHORN_SPEED_OUT',WORK+'/results.jsonl')
FC,TE=DL+'/fastcopy/FastCopy.exe',DL+'/teracopy/TeraCopy.exe'
RG,FD,Z,TAR=DL+'/rg/rg.exe',DL+'/fd/fd.exe','C:/Program Files/7-Zip/7z.exe','C:/Windows/System32/tar.exe'
sh=lambda c:subprocess.run(c,stdout=-3,stderr=-3,shell=isinstance(c,str)).returncode
FILES={'tree':(5000,25_000_000,100),'flat':(2000,10_000_000,2000),'big':(1,1<<30,1),'one':(5000,25_000_000,1)}   # files, bytes, marked items
class SHF(ctypes.Structure): _fields_=[('hwnd',ctypes.c_void_p),('f',ctypes.c_uint),('src',ctypes.c_wchar_p),('dst',ctypes.c_wchar_p),('fl',ctypes.c_ushort),('ab',ctypes.c_int),('m',ctypes.c_void_p),('t',ctypes.c_wchar_p)]
def explorer(func,a,b,bin=False):
    names='\0'.join(W(e.path) for e in os.scandir(a))+'\0\0'; buf=ctypes.create_unicode_buffer(names,len(names)+1)
    o=SHF(None,func,ctypes.cast(buf,ctypes.c_wchar_p),(W(b)+'\0') if b else None,0x10|0x400|0x200|(0x40 if bin else 0),0,None,None)
    r=ctypes.windll.shell32.SHFileOperationW(ctypes.byref(o)); assert r==0 and not o.ab,(r,o.ab)
def mybin():
    """(info file, content file) pairs in the measured drive's recycle bin that came from this test's own run folder"""
    o=[]
    for d in glob.glob(R[:3]+'$RECYCLE.BIN/S-*'):
        try: L=os.listdir(d)
        except PermissionError: continue
        for n in L:
            if n.startswith('$I'):
                try: x=open(f'{d}/{n}','rb').read()
                except OSError: continue
                p=x[28:].decode('utf-16le','ignore') if x[:1]==b'\x02' else x[24:].decode('utf-16le','ignore')
                if p.lower().startswith(W(RUN).lower()+'\\'): o.append((f'{d}/{n}',f'{d}/$R{n[2:]}'))
    return o
def purge():
    for i,r in mybin():
        if os.path.isdir(r): shutil.rmtree(r)
        elif os.path.exists(r): os.remove(r)
        os.remove(i)
_c={}; _k=itertools.count(1)
def core(mode):
    if mode not in _c: _c[mode]=Core('core-'+mode,mode)
    return _c[mode]
def ctime(c,l): return c.do(l+'\nquery path left')[0]
def cnav(c,a,b):
    for l in ('exec panel.switch',f'navigate "{vp(b)}"','wait','exec panel.switch',f'navigate "{vp(a)}"','wait'): c.p.stdin.write(l+'\n')
    c.do('query path left'); 
def desk():
    if 'd' not in _c: _c['d']=Desk()
    return _c['d']
def closeall():
    for k,v in list(_c.items()):
        try: v('quit') if k=='d' else v.close()
        except Exception: pass
    _c.clear()
def transfer(op,tool,kind,a,b):
    n,by,items=FILES[kind]; mv=op=='move'; dele=op in('delete','trash')
    gone=lambda:not os.path.exists(a) or count(a)[0]==0
    def whole():   # the full size can be reserved long before the data is there: nobody may still hold the file open
        if kind!='big': return True
        h=ctypes.windll.kernel32.CreateFileW(W(b)+'\\big.bin',0x80000000,0,None,3,0,None)
        if h in(-1,0xFFFFFFFF,0xFFFFFFFFFFFFFFFF): return False
        ctypes.windll.kernel32.CloseHandle(ctypes.c_void_p(h)); return True
    done=(lambda:not any(os.scandir(a))) if dele else (lambda:count(b)==(n,by) and whole() and (not mv or gone()))
    t=time.perf_counter; A,B=W(a),W(b)
    if tool.startswith('core'):
        c=core('fast' if tool.endswith('fast') else 'safe'); cnav(c,a,b); c.p.stdin.write('exec select.all\n'); c.do('query path left')
        cmd={'copy':'exec file.copy {}','move':'exec file.move {}','delete':'exec file.delete_permanent {"confirmed":true}','trash':'exec file.trash {"confirmed":true}'}[op]
        return ctime(c,cmd),done()
    if tool=='desktop':
        d=desk(); d('nav',side='right',path=b); d('nav',side='left',path=a)
        r=d('job',key={'copy':'F5','move':'F6','delete':'Shift+Delete','trash':'F8'}[op],dir=a,sel=items); return r['s'],done() and r['end']!='Failed'
    if tool=='tc':
        TC.extra='UseTrash=%d\n'%(op=='trash')
        g=TCB(a,b); time.sleep(.6)
        assert text(g.main) and any(W(a).lower() in text(c).lower() for c in kids(g.main))
        try: return g.run({'copy':905,'move':906}.get(op,908),done),True
        finally: g.p.kill()
    if tool=='dc':
        g=DCB(a,b); time.sleep(1.5)
        try: return g.run({'copy':0x74,'move':0x75}.get(op,0x77),done),True
        finally: g.p.kill()
    if tool=='far':
        r,s=far(op,a,b); return r,done()
    if tool=='teracopy': open(WORK+'/list.txt','w',encoding='utf-8-sig').write('\n'.join(W(e.path) for e in os.scandir(a)))
    t0=t()
    if tool=='explorer':
        explorer({'copy':2,'move':1}.get(op,3),a,None if dele else b,op=='trash'); return t()-t0,done()
    c={'robocopy8':['robocopy',A,B,'/E','/MT:8']+(['/MOVE'] if mv else []),'robocopy1':['robocopy',A,B,'/E']+(['/MOVE'] if mv else []),
       'robocopyJ':['robocopy',A,B,'/E','/J'],'xcopy':f'xcopy /e /q /y "{A}" "{B}"','copycmd':f'copy /y "{A}\\*" "{B}"','movecmd':f'move /y "{A}\\*" "{B}"',
       'fastcopy':[FC,'/cmd='+{'copy':'force_copy','move':'move','delete':'delete'}.get(op,'x'),'/no_ui','/log=FALSE']+(['/no_confirm_del'] if dele else [])+[A+'\\*']+([] if dele else ['/to='+B+'\\']),
       'teracopy':[TE,op.capitalize(),'*'+W(WORK+'/list.txt')]+([] if dele else [B])+['/Close'],
       'rmdir':f'rmdir /s /q "{A}"','psremove':['powershell','-NoProfile','-Command',f"Remove-Item -Recurse -Force '{A}\\*'"],
       'robomir':['robocopy',B,A,'/MIR','/MT:8']}[tool]
    if isinstance(c,list) and c[0]=='robocopy': c+=['/NFL','/NDL','/NJH','/NJS','/NP','/R:0']
    if tool in('fastcopy','teracopy'): subprocess.run(c,timeout=150)
    else: sh(c)
    s=t()-t0
    if tool=='rmdir': return s,not os.path.exists(a)
    return s,done()
def filejob(op,kind,cross=False):
    def f(tool):
        n=f'{op}-{os.getpid()}-{next(_k)}'; b=f'{RUN}/{n}/b'; os.makedirs(b)
        if op=='copy': a=f'{R}/src/{kind}'; count(a)
        else:
            a=(CRUN if cross else RUN)+f'/{n}/a'; sh(['robocopy',W(f'{R}/src/{kind}'),W(a),'/E','/MT:4']); assert count(a)==FILES[kind][:2]
        quiet()
        try: return transfer(op,tool,kind,a,b)
        finally:
            if op=='trash': purge()
            for d in (f'{RUN}/{n}',f'{CRUN}/{n}'): wipe(d)
    return f
NAMES,LP,CODE,ZIP=R+'/names',R+'/lp',R+'/code',R+'/zips/src.zip'; WORD='LocalProvider'
def timed(c,**k):
    t=time.perf_counter(); r=subprocess.run(c,capture_output=True,shell=isinstance(c,str),**k); return time.perf_counter()-t,r.stdout
lines=lambda o:len([l for l in o.splitlines() if l.strip()])
def listing(tool):
    D=LP+'/list'
    if tool=='core': c=core('safe'); c.do(f'navigate "{vp(LP)}"\nwait\nquery path left'); time.sleep(.3); return ctime(c,f'navigate "{vp(D)}"\nwait'),''
    if tool=='desktop':
        d=desk(); d('nav',side='left',path=LP); r=d('enter',expect='100000',prefix='entry-'); return r['s'],f"first rows {r['first']:.3f}"
    if tool=='far': return far2('list',W(D),LP)
    if tool=='tc':
        TC.extra=''; g=TCB(LP,LP); time.sleep(.6)
        try:
            lab=[c for c in kids(g.main)]; g.cm(2050); time.sleep(.1); g.cm(2050)
            key(g.main,0x24); time.sleep(.1); key(g.main,0x28); time.sleep(.3)
            t=time.perf_counter(); key(g.main,0x0D)
            while time.perf_counter()-t<30:
                for c in lab:
                    if '100000 file' in text(c): return time.perf_counter()-t,text(c)
                time.sleep(.005)
            return None,'no label'
        finally: g.p.kill()
    c={'cli':[CLI,'ls',D,'--len','50'],'dir':f'dir /b "{W(D)}"','ps':['powershell','-NoProfile','-Command',f"(Get-ChildItem '{D}').Count"],'fd':[FD,'-I','-H','-d','1','.',D]}[tool]
    s,o=timed(c); return s,lines(o)
def names(tool,q='*777*'):
    if tool=='core': c=core('safe'); s,o=c.do('exec find.start '+json.dumps(dict(name=q,scope='custom',roots=[dict(path=vp(NAMES))]))+'\nquery find-status'); return s,re.search(r'"total":(\d+)',o)[1]
    if tool=='desktop': d=desk(); d('nav',side='left',path=NAMES); r=d('find',name=q); return r['s'],r['counts']
    if tool=='far': return apart('find',q,NAMES)
    if tool=='tc': return tcfind(NAMES,q)
    if tool=='everything': s,o=timed([ES,'-instance','hb',q]); return s,lines(o)
    c={'cli':[CLI,'find','--root',NAMES,'--name',q,'--index','off'],'dir':f'dir /s /b "{W(NAMES)}\\{q}"','where':f'where /r "{W(NAMES)}" {q}','ps':['powershell','-NoProfile','-Command',f"(Get-ChildItem -Recurse -Filter '{q}' '{NAMES}').FullName"],'fd':[FD,'-I','-H','-g',q,NAMES],'rg':[RG,'--files','--no-ignore','--hidden','-g',q,NAMES]}[tool]
    s,o=timed(c); return s,lines(o)
def content(tool):
    if tool=='core': c=core('safe'); s,o=c.do('exec find.start '+json.dumps(dict(name='',content=WORD,match_case=True,scope='custom',roots=[dict(path=vp(CODE))]))+'\nquery find-status'); return s,re.search(r'"total":(\d+)',o)[1]
    if tool=='desktop': d=desk(); d('nav',side='left',path=CODE); r=d('find',content=WORD); return r['s'],r['counts']
    if tool=='tc': return tcfind(CODE,'',WORD)
    if tool=='far': return apart('content',WORD,CODE)
    c={'cli':[CLI,'find','--root',CODE,'--content',WORD,'--match-case'],'findstr':f'findstr /s /m /l {WORD} "{W(CODE)}\\*"','rg':[RG,'-l','--no-ignore','--hidden','-F',WORD,CODE],'ps':['powershell','-NoProfile','-Command',f"(Get-ChildItem -Recurse -File '{CODE}' | Select-String -SimpleMatch -CaseSensitive -List {WORD}).Path"]}[tool]
    s,o=timed(c); return s,lines(o)
SRC=R+'/src/zipsrc'
def rundir(p):
    d=f'{RUN}/{p}-{os.getpid()}-{next(_k)}'; os.makedirs(d+'/a'); os.makedirs(d+'/b'); return d
def wipe(d):
    for _ in range(5):
        if not os.path.exists(d): return
        shutil.rmtree(d,ignore_errors=True); time.sleep(.2)
def pack(tool):
    d=rundir('pk'); o=d+'/b/x.zip'; items=[e.path for e in os.scandir(SRC)]
    try:
        if tool=='desktop':
            k=desk(); k('nav',side='right',path=d+'/b'); k('nav',side='left',path=SRC); r=k('job',key='Alt+F5',dir=SRC,sel=len(items)); s=r['s']
        elif tool=='tc':
            TC.extra=''; g=TCB(SRC,d+'/b'); time.sleep(.6)
            try: s=g.run(508,lambda:any(os.scandir(d+'/b')))
            finally: g.p.kill()
        else: s,_=timed({'cli':[CLI,'pack','--dest',o,*items],'7z':[Z,'a','-tzip',W(o),W(SRC)+'\\*'],'7z0':[Z,'a','-tzip','-mx0',W(o),W(SRC)+'\\*'],'tar':[TAR,'-a','-cf',o,'-C',SRC,*[os.path.basename(i) for i in items]],'ps':['powershell','-NoProfile','-Command',f"Compress-Archive -Path '{SRC}/*' -DestinationPath '{o}'"]}[tool],env=iso('cli'))
        f=[e for e in os.scandir(d+'/b')]; return s,f'{f[0].stat().st_size/1e6:.1f} MB' if f else 'no file'
    finally: wipe(d)
def unpack(tool):
    d=rundir('up'); b=d+'/b'; a=d+'/a'; shutil.copy(ZIP,a+'/src.zip'); want=count(SRC)
    try:
        if tool=='desktop':
            k=desk(); k('nav',side='right',path=b); k('nav',side='left',path=a); s=k('job',key='Alt+F9',dir=a,sel=1)['s']
        elif tool=='tc':
            TC.extra=''; g=TCB(a,b); time.sleep(.6)
            try: s=g.run(509,lambda:count(b)==want)
            finally: g.p.kill()
        else: s,_=timed({'cli':[CLI,'unpack','--dest',b,ZIP],'clifast':[CLI,'unpack','--fast','--dest',b,ZIP],'7z':[Z,'x','-y','-o'+W(b),W(ZIP)],'tar':[TAR,'-xf',ZIP,'-C',b],'ps':['powershell','-NoProfile','-Command',f"Expand-Archive '{ZIP}' '{b}'"]}[tool],env=iso('cli'))
        return s,count(b)==want
    finally: wipe(d)
def undo(op,kind,cross=False):
    def f(tool):
        n=rundir('un'); b=n+'/b'; a=n+'/a'; want=FILES[kind][:2]
        if cross: a=CRUN+'/'+os.path.basename(n)+'/a'
        try:
            sh(['robocopy',W(f'{R}/src/{kind}'),W(a),'/E','/MT:4'])
            if tool=='core':
                c=core('safe'); cnav(c,a,b); c.do('exec select.all\nquery path left')
                c.do({'copy':'exec file.copy {}','move':'exec file.move {}','trash':'exec file.trash {"confirmed":true}'}[op]+'\nquery path left'); time.sleep(1)
                s=ctime(c,'exec file.undo')
            else:
                d=desk(); d('nav',side='right',path=b); d('nav',side='left',path=a)
                d('job',key={'copy':'F5','move':'F6','trash':'F8'}[op],dir=a,sel=FILES[kind][2]); time.sleep(1.2); s=d('job',key='Control+z',dir=a,sel=0)['s']
            return s,count(a)==want and count(b)[0]==0
        finally:
            if op=='trash': purge()
            wipe(n); wipe(os.path.dirname(a))
    return f
# job: (function that times one tool, tools, rounds)
JOBS={
 'copy-tree':(filejob('copy','tree'),['fastcopy','teracopy','core','corefast','desktop','robocopy8','robocopy1','xcopy','explorer','tc','dc','far'],3),
 'copy-flat':(filejob('copy','flat'),['fastcopy','teracopy','core','corefast','desktop','robocopy8','robocopy1','copycmd','explorer','tc','dc','far'],3),
 'copy-big':(filejob('copy','big'),['fastcopy','teracopy','core','desktop','robocopy8','robocopyJ','copycmd','explorer','tc','dc','far'],3),
 'move-same':(filejob('move','flat'),['fastcopy','teracopy','core','desktop','movecmd','robocopy8','explorer','tc','dc','far'],3),
 'move-cross':(filejob('move','tree',True),['fastcopy','teracopy','core','desktop','robocopy8','robocopy1','explorer','tc','dc','far'],3),
 'copy-one':(filejob('copy','one'),['core','corefast','desktop','robocopy8','robocopy1','xcopy','fastcopy','teracopy','tc','dc','far','explorer'],3),
 'move-cross-one':(filejob('move','one',True),['core','desktop','robocopy8','fastcopy','teracopy','tc'],3),
 'delete':(filejob('delete','tree'),['fastcopy','core','desktop','rmdir','psremove','robomir','explorer','tc','far'],3),
 'trash':(filejob('trash','flat'),['core','desktop','explorer','tc','dc'],3),
 'list':(listing,['core','cli','desktop','dir','ps','fd','tc','far'],5),
 'names':(names,['core','cli','desktop','everything','dir','where','ps','fd','rg','tc','far'],5),
 'content':(content,['core','cli','desktop','findstr','rg','ps','tc','far'],5),
 'pack':(pack,['cli','desktop','7z','7z0','tar','ps','tc'],3),
 'unpack':(unpack,['cli','clifast','desktop','7z','tar','ps','tc'],3),
 'undo-copy':(undo('copy','tree'),['core','desktop'],3),
 'undo-move':(undo('move','tree',True),['core','desktop'],3),
 'undo-trash':(undo('trash','flat'),['core','desktop'],3)}
QUICKTHORN=['core','corefast','cli','clifast','desktop']
def run(job,tools=None,rounds=None):
    f,T,n=JOBS[job]; tools=[t for t in T if t in (QUICKTHORN if tools==['quickthorn'] else tools)] if tools else T; e=None
    if 'everything' in tools: e,_=everything()
    try:
        for r in range(rounds or n):
            for tool in random.sample(tools,len(tools)):
                before=None
                try: (s,ok),before,_,_=steady(lambda:f(tool))
                except Exception as x: s,ok=None,f'{type(x).__name__}: {x}'[:300]
                with open(OUT,'a',encoding='utf8') as o: o.write(json.dumps(dict(sc=job,tool=tool,s=s,ok=ok,round=r,before=before,at=time.strftime('%Y-%m-%d %H:%M:%S')))+'\n')
                print(job,tool,None if s is None else round(s,3),ok,flush=True); time.sleep(.5)
    finally:
        closeall()
        if e: subprocess.run([EV,'-instance','hb','-quit'])
if __name__=='__main__':
    a=sys.argv[1:]
    if not a or (a[0]!='all' and not set(a[0].split(','))<=set(JOBS)): sys.exit(__doc__+'\njobs: '+' '.join(JOBS))
    for j in JOBS if a[0]=='all' else a[0].split(','):
        with turn(): run(j,a[1].split(',') if len(a)>1 and a[1]!='all' else None,int(a[2]) if len(a)>2 else None)
