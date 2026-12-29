"""Results in, tables and report page out.
python report.py results.jsonl                              print the middle values
python report.py results.jsonl --before older.jsonl         ... next to older results
python report.py results.jsonl --page out.html notes.html   write the page; notes.html holds its texts"""
import json,os,statistics as st,sys
HERE=os.path.dirname(os.path.abspath(__file__))
# tool: (label, group); groups: h Quickthorn, w Windows and command-line tools, c other products
T={'core':('Quickthorn core','h'),'corefast':('Quickthorn core, Fast mode','h'),'desktop':('Quickthorn desktop','h'),'cli':('quickthorn-cli (new process)','h'),'clifast':('quickthorn-cli, Fast mode','h'),
 'robocopy8':('robocopy, 8 threads','w'),'robocopy1':('robocopy, 1 thread','w'),'robocopyJ':('robocopy, unbuffered','w'),'xcopy':('xcopy','w'),'copycmd':('copy (cmd)','w'),'movecmd':('move (cmd)','w'),
 'rmdir':('rmdir /s /q','w'),'psremove':('PowerShell Remove-Item','w'),'robomir':('robocopy mirror from empty','w'),'dir':('dir (cmd)','w'),'ps':('PowerShell','w'),'fd':('fd','w'),'rg':('ripgrep','w'),'where':('where','w'),'findstr':('findstr','w'),
 '7z':('7-Zip','c'),'7z0':('7-Zip, no compression','c'),'tar':('tar (Windows)','w'),'explorer':('Explorer copy engine','c'),'tc':('Total Commander','c'),'dc':('Double Commander','c'),'fastcopy':('FastCopy','c'),'teracopy':('TeraCopy','c'),'far':('Far Manager','c'),'everything':('Everything (index)','c')}
O=[('copy-one','Copy one folder','5,000 files of 5 KB in 100 subfolders, same drive'),('copy-tree','Copy 100 marked folders','the same 5,000 files, folders marked one by one'),('copy-flat','Copy many marked files','2,000 files of 5 KB marked one by one in one folder'),('copy-big','Copy one big file','1 GB, same drive'),
 ('move-same','Move on the same drive','2,000 marked files'),('move-cross-one','Move one folder to another drive','5,000 files of 5 KB, C: to S:'),('move-cross','Move 100 marked folders to another drive','the same 5,000 files'),('delete','Delete for good','5,000 files in 100 folders'),('trash','Move to the Recycle Bin','2,000 marked files'),
 ('undo-copy','Undo a copy','5,000 files'),('undo-move','Undo a move between drives','5,000 files'),('undo-trash','Undo a trash (restore)','2,000 files'),
 ('list','Open a huge folder','100,000 files in one folder'),('names','Find files by name','*777* among 100,000 files in 1,000 folders'),('content','Find text inside files','one word in 5,965 source files, 82 MB'),
 ('pack','Create a ZIP','2,831 files, 47 MB'),('unpack','Unpack a ZIP','2,831 files, 47 MB')]
f=lambda s:'–' if s is None else f'{s*1000:.0f} ms' if s<1 else f'{s:.2f} s' if s<10 else f'{s:.1f} s'
NOTE={('names','everything'):'Searches an index prepared beforehand',('copy-big','tc'):'Freshly started; repeat copies in the same window took 1.8 to 2.0 s'}
SPEC={('pack','ps'):'PowerShell Compress-Archive',('unpack','ps'):'PowerShell Expand-Archive',('pack','7z'):'7-Zip, compressed (12 MB)',('pack','7z0'):'7-Zip, not compressed (47 MB)',('pack','tar'):'tar, compressed (12 MB)',('pack','tc'):'Total Commander, compressed (12 MB)',('pack','cli'):'quickthorn-cli, compressed (17 MB)',('pack','desktop'):'Quickthorn desktop, compressed (17 MB)',('names','everything'):'Everything (ready index)'}
def read(p):
    D={}
    for l in open(p,encoding='utf8'):
        r=json.loads(l)
        if r['s'] is not None and r['ok'] not in (False,None): D.setdefault(r['sc'],{}).setdefault(r['tool'],[]).append(r['s'])
    return D
def table(D,B):
    for sc,n,_ in O:
        if sc not in D: continue
        print('\n'+n); best=min(st.median(x) for t,x in D[sc].items() if T[t][1]!='h') if any(T[t][1]!='h' for t in D[sc]) else None
        for t,x in sorted(D[sc].items(),key=lambda i:st.median(i[1])):
            m=st.median(x); old=B.get(sc,{}).get(t)
            print(f"   {T[t][0]:28}{f(m):>9}"+(f"  before {f(st.median(old)):>9}  {st.median(old)/m:5.2f}x" if old else '')+(f"  {'fastest' if m<=best else f'{m/best:.2f}x the fastest other tool'}" if best and T[t][1]=='h' else '')+'   '+' '.join(f'{v:.3f}' for v in x))
def page(D,out,notes):
    data=[dict(n=n,d=d,t=[dict(k=t,l=SPEC.get((sc,t),T[t][0]),g=T[t][1],m=round(st.median(x),4),r=[round(v,4) for v in x],note=NOTE.get((sc,t),'')) for t,x in D[sc].items()]) for sc,n,d in O if sc in D]
    runs=sum(len(x) for v in D.values() for x in v.values()); h=open(HERE+'/page.html',encoding='utf8').read().replace('__DATA__',json.dumps(data,ensure_ascii=False,separators=(',',':')))
    for part in open(notes,encoding='utf8').read().split('<!--')[1:]:
        k,v=part.split('-->',1); h=h.replace(f'__{k}__',v.strip().replace('{runs}',str(runs)))
    left=[k for k in ('INTRO','AFTER','FINDINGS','OVER','TRUST','HOW') if f'__{k}__' in h]; assert not left,f'missing in {notes}: {left}'
    open(out,'w',encoding='utf8',newline='\n').write(h); print(out,runs,'runs')
if __name__=='__main__':
    a=sys.argv[1:]
    if not a: sys.exit(__doc__)
    D=read(a[0])
    if '--page' in a: i=a.index('--page'); page(D,a[i+1],a[i+2])
    else: table(D,read(a[a.index('--before')+1]) if '--before' in a else {})
