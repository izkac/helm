"""Fetch the tools to compare with (checked against known hashes) and create the test files. Both steps skip what is there."""
import hashlib,os,shutil,subprocess,sys,time,urllib.request
from concurrent.futures import ThreadPoolExecutor
from quickthorn import DL,R,REPO
Z='C:/Program Files/7-Zip/7z.exe'; W=lambda p:p.replace('/','\\'); GH='https://github.com/'
TOOLS={   # name: (address, sha256, file that proves it is unpacked)
 'far':(GH+'FarGroup/FarManager/releases/download/ci/v3.0.6770.5088/Far_3.0.6770.5088_x64_20261222_62d8a4d.7z','97300522f34462a9521521008ddd4f9055c3304f75eded0125227e9dd564d0d0','Far.exe'),
 'dc':(GH+'doublecmd/doublecmd/releases/download/v1.2.12/doublecmd-1.2.12.x86_64-win64.zip','7fe970e9d40d24bfe447f2bad9cc314155d1212973ecd5a124e920b01e4c4026','doublecmd/doublecmd.exe'),
 'rg':(GH+'BurntSushi/ripgrep/releases/download/16.0.0/ripgrep-16.0.0-x86_64-pc-windows-msvc.zip','f418ae83e63046a94a7b5f3a44bf3a169f66e689164856ecee02547131c73931','rg.exe'),
 'fd':(GH+'sharkdp/fd/releases/download/v10.5.2/fd-v10.5.2-x86_64-pc-windows-msvc.zip','7edac75ef96b7e9a01ebb251a21ee86ea365a09adcfb865f1ec3346a906153b6','fd.exe'),
 'everything':('https://www.voidtools.com/Everything-1.4.1.1032.x64.zip','698df475ec44e638f66f1b6a32d28fea613cec78d3b6310e6abe53431eeb940c','everything.exe'),
 'es':('https://www.voidtools.com/ES-1.1.1.40.x64.zip','a4e0f429c03f7b768cf777ad25a55c10c1b82ff06d5cae4ac52925b7b19b16ec','es.exe'),
 'tc':('https://totalcommander.ch/115801/tcmd115801x64.exe','e1b86b14d473af6168b7328ea62268cce4b0da8b3a5582baaaf8653927d91f86','TOTALCMD64.EXE'),
 'fastcopy':('https://raw.githubusercontent.com/FastCopyLab/FastCopyDist2/main/FastCopy5.12.1_installer.exe','33be79ce7f72a9c014e69005bbc262f39e7d8f614977d03e3819457c83e949e8','FastCopy.exe'),
 'teracopy':('https://codesector.com/files/teracopy.exe','22f050b51c80a344cbdaf368c7f6a9266efca4d95b5109d606466906a421ff7e','TeraCopy.exe')}
def run(*c): subprocess.run([W(x) if '/' in x and not x.startswith('/') else x for x in c],check=True,stdout=-3,timeout=300)
def tool(name):
    url,sha,proof=TOOLS[name]; d=f'{DL}/{name}'
    if os.path.exists(f'{d}/{proof}'): return
    pk=f'{DL}/_{name}'; shutil.rmtree(pk,ignore_errors=True); os.makedirs(pk); f=pk+'/'+url.rsplit('/',1)[1]
    data=urllib.request.urlopen(urllib.request.Request(url,headers={'User-Agent':'Mozilla/5.0'}),timeout=120).read()
    if hashlib.sha256(data).hexdigest()!=sha: raise SystemExit(f'{name}: the download is not the file these measurements used. Check the new version yourself, then update its address and hash here.')
    open(f,'wb').write(data)
    if name=='tc': run(Z,'x','-y','-o'+pk+'/sfx',f); run(Z,'x','-y','-o'+d,pk+'/sfx/INSTALL.CAB')
    elif name=='fastcopy': run(f,'/SILENT','/EXTRACT64','/DIR='+W(pk+'/x'))
    elif name=='teracopy':
        run(f,'/extract:'+W(pk+'/msi')); m=[os.path.join(r,x) for r,_,F in os.walk(pk) for x in F if x.lower().endswith('.msi')]
        m=[x for x in m if 'x64' in x.lower()] or m; subprocess.run(f'msiexec /a "{W(m[0])}" /qn TARGETDIR="{W(pk)}\\x"',check=True)
    else: run(Z,'x','-y','-o'+d,f)
    if not os.path.exists(f'{d}/{proof}'):   # packed inside a versioned folder
        at=next(r for r,_,F in os.walk(pk if name in('fastcopy','teracopy') else d) if proof.rsplit('/',1)[-1] in F)
        os.makedirs(d,exist_ok=True)
        for x in os.listdir(at): shutil.move(f'{at}/{x}',f'{d}/{x}')
    assert os.path.exists(f'{d}/{proof}'); shutil.rmtree(pk); print('ready:',name,flush=True)
blob=None
def files(d,n,size,name):
    os.makedirs(d)
    for i in range(n):
        o=(i*7919+len(d)*104729)%((1<<20)-size) if size else 0
        with open(f'{d}/{name(i)}','wb') as f:
            if size: f.write(blob[o:o+size])
def make(path,build):
    if os.path.exists(path): return
    t=time.time(); build(path+'.part'); os.rename(path+'.part',path); print('made',path,round(time.time()-t),'s',flush=True)
def big(d):
    os.makedirs(d)
    with open(d+'/big.bin','wb') as f:
        for _ in range(1024): f.write(os.urandom(1<<20))
def names(d):
    with ThreadPoolExecutor(3) as p: list(p.map(lambda i:files(f'{d}/sub{i:04}',100,0,lambda k:f'report-{i*100+k:06}.txt'),range(1000)))
def code(*parts):
    def f(d):   # a fixed commit, so that later runs search and pack the same files
        os.makedirs(d); a=subprocess.run(['git','-C',REPO,'archive','9cc5c841d',*parts],check=True,capture_output=True).stdout
        subprocess.run(['C:/Windows/System32/tar.exe','-xf','-','-C',d],input=a,check=True)
    return f
def tree(d):
    for i in range(100): files(f'{d}/d{i:03}',50,5000,lambda k:f'file-{i*50+k:05}.dat')
def fixture():
    global blob; blob=os.urandom(1<<20); S=R+'/src'
    if shutil.disk_usage(R[:3]).free<8<<30: raise SystemExit(f'{R[:2]} needs 8 GB free')
    for d in (S,R+'/lp',R+'/zips',R+'/run'): os.makedirs(d,exist_ok=True)
    make(S+'/tree',tree); make(S+'/one',lambda d:shutil.copytree(S+'/tree',d+'/tree')); make(S+'/flat',lambda d:files(d,2000,5000,lambda k:f'item-{k:05}.dat')); make(S+'/big',big)
    make(R+'/names',names); make(R+'/lp/list',lambda d:files(d,100000,0,lambda k:f'entry-{(k*7919)%100000:06}.txt'))
    make(R+'/code',code('crates','apps','docs','openspec')); make(S+'/zipsrc',code('crates','apps'))
    if not os.path.exists(R+'/zips/src.zip'): subprocess.run([Z,'a','-tzip','-bso0','-bsp0',W(R+'/zips/src.zip'),'.'],cwd=S+'/zipsrc',check=True)
if __name__=='__main__':
    if 'files' not in sys.argv:
        for n in TOOLS: tool(n)
    if 'tools' not in sys.argv: fixture()
    print('all in place')
