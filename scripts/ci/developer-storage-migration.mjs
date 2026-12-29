// Private two-volume fixture. Run with a current quickthorn-cli on PATH from a
// checkout on a different physical volume from the system temp folder.
import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";

const a=mkdtempSync(join(tmpdir(),"quickthorn-migration-"));
const b=mkdtempSync(join(process.cwd(),".quickthorn-migration-"));
const config=join(a,"cfg");
const sandbox=join(a,"sandbox");
const env={...process.env,QUICKTHORN_WIRING_SANDBOX:sandbox};
const prefix=["managed","--config-dir",config,"--json","protect"];
const run=(...args)=>JSON.parse(execFileSync("quickthorn-cli",[...prefix,...args],{env,encoding:"utf8"}));
const apply=(...args)=>{
  const change=["configure",...args];
  const draft=run(...change,"--dry-run");
  return run(...change,"--plan",draft.plan,"--yes");
};
const write=(p,v)=>writeFileSync(p,JSON.stringify(v));
const read=p=>JSON.parse(readFileSync(p,"utf8"));
try {
  const folders=[join(a,"projects"),join(a,"home"),join(b,"one"),join(b,"two"),join(b,"three")];
  folders.forEach(p=>mkdirSync(p));
  const [repo,home]=folders;
  const args=folders.flatMap(f=>["--watch",f]);
  const start=apply("--manual",...args,"--keep-free","1M");
  assert.equal(start.drives.length,2,"Choose two distinct local volumes");
  const file=join(config,"protection.local.json");
  const old=read(file);
  old.version=1;
  delete old.preferences;
  delete old.homeIdentity;
  write(file,old);
  const vars=["SCCACHE_DIR","GOCACHE","GRADLE_USER_HOME","npm_config_cache","pnpm_config_store_dir","PIP_CACHE_DIR","UV_CACHE_DIR","PLAYWRIGHT_BROWSERS_PATH"];
  const wiring=join(config,"wiring.local.json");
  const jobs=join(config,"protection-jobs.json");
  const pin=join(repo,".keep");
  const profile=join(sandbox,"home",".profile");
  mkdirSync(join(sandbox,"home"),{recursive:true});
  writeFileSync(profile,"# retain existing shell integration");
  writeFileSync(pin,"preserve");
  write(wiring,{userEnv:Object.fromEntries(vars.map(name=>[name,{written:join(home,"cache",name),previous:null}]))});
  write(jobs,[{id:"old",pid:0,started:null,lost:true,bytes:{[start.drives[0].volume]:42}}]);
  const keep=[profile,pin,wiring,jobs];
  const bytes=()=>keep.map(p=>readFileSync(p,"utf8"));
  const before=bytes();
  const status=run("status");
  assert.equal(read(file).version,1);
  assert.equal(status.drives.flatMap(d=>d.folders).length,5);
  assert.equal(status.drives.find(d=>d.volume===start.drives[0].volume).reserved,42);
  assert.deepEqual(status.preferences.routes,[]);
  const saved=apply("--watch",repo,"--keep-free","2M");
  assert.equal(saved.scheduled,false);
  assert.equal(saved.automatic,false);
  assert.equal(saved.drives.find(d=>d.folders.includes(repo)).reserve,2*1024**2);
  assert.equal(saved.drives.find(d=>!d.folders.includes(repo)).reserve,1024**2);
  assert.deepEqual(bytes(),before);
  assert.equal(read(file).version,2);
  // Optional previous-release CLI. It must refuse this policy before checking.
  if (process.argv[2]) {
    const policyBytes=readFileSync(file,"utf8");
    const result=spawnSync(process.argv[2],[...prefix,"check"],{env,encoding:"utf8"});
    assert.ifError(result.error);
    assert.notEqual(result.status,0);
    assert.match(result.stderr+result.stdout,/unknown field|version|invalid .*protection/i);
    assert.equal(readFileSync(file,"utf8"),policyBytes);
    assert.deepEqual(bytes(),before);
    console.log("Previous worker rejected version 2 without changing state");
  }
  run("release","--job","old","--yes");
  apply("--home",home,"--route","jest");
  const job=["run","--volume",home,"--growth","1M","--tool","jest","--repo",repo,"--"];
  const out=spawnSync("quickthorn-cli",[...prefix,...job,join(a,"missing-command")],{env,encoding:"utf8"});
  assert.notEqual(out.status,0);
  const dir=join(home,"temp","jest");
  const session=join(dir,readdirSync(dir)[0]);
  const report=run("scan");
  const issues=[];
  if(!read(join(session,".quickthorn-lease.json")).supervisionLost)issues.push("No evidence of failed start");
  if(!report.items.some(row=>row.path===session&&!row.eligible))issues.push("Session not discovered");
  assert.deepEqual(issues,[]);
  const restore=run("configure","--restore","npm","--dry-run");
  run("configure","--restore","npm","--plan",restore.plan,"--yes");
  assert.equal(read(wiring).userEnv.npm_config_cache,undefined);
  assert.equal(Object.keys(read(wiring).userEnv).length,7);
  assert.equal(existsSync(join(sandbox,"user-env.json")),false);
  console.log("Verified two drives, five folders, prior grants, failed launch, discovered session and selective retirement");
} finally {
  rmSync(a,{recursive:true,force:true});
  rmSync(b,{recursive:true,force:true});
}
