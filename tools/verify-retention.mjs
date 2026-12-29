// Run only with a trusted local AFS executable. Every source and home is disposable.
import assert from "node:assert/strict"
import {spawnSync,execFileSync} from "node:child_process"
import fs from "node:fs"
import {join} from "node:path"
import os from "node:os"
import {createHash} from "node:crypto"

const bin=fs.realpathSync(process.argv[2])
const tmp=fs.realpathSync(fs.mkdtempSync(join(os.tmpdir(),"afs-retain-")))
const env={...process.env,HOME:tmp,GIT_CONFIG_GLOBAL:"/dev/null",GIT_CONFIG_NOSYSTEM:"1",
  GIT_AUTHOR_NAME:"Test",GIT_COMMITTER_NAME:"Test",GIT_AUTHOR_EMAIL:"test@example.invalid",
  GIT_COMMITTER_EMAIL:"test@example.invalid"}
for(const k of Object.keys(env)) if(/^(AETHERFS_|GIT_(DIR|INDEX_FILE|COMMON_DIR|WORK_TREE|CONFIG_KEY|CONFIG_VALUE|CONFIG_COUNT|ALTERNATE|OBJECT))/.test(k)) delete env[k]
function run(...args){
  return spawnSync(bin,["--home",env.AETHERFS_HOME,"--json","--json-errors",...args],{cwd:tmp,env,encoding:"utf8",timeout:30000})
}
function afs(...args){
  const r=run(...args)
  assert.equal(r.status,0,args[0]+": "+(r.stdout+r.stderr).slice(0,300))
  return JSON.parse(r.stdout)
}
const git=(cwd,...args)=>execFileSync("git",args,{cwd,env,encoding:"utf8",timeout:30000}).trim()
function repo(p){
  fs.mkdirSync(p)
  git(p,"init","-qb","main")
  fs.writeFileSync(join(p,"a"),"original")
  fs.writeFileSync(join(p,".gitignore"),"local-data/\n")
  git(p,"add","-A")
  git(p,"commit","-qm","init")
  git(p,"branch","inherited")
  return p
}
const identity=p=>[git(p,"rev-parse","HEAD"),git(p,"show-ref"),git(p,"stash","list","--format=%H"),git(p,"ls-files","--stage"),fs.readFileSync(join(p,"a"),"utf8")]
function sample(name, multi=false){
  const dir=join(tmp,name+(multi?"-two":""))
  fs.mkdirSync(dir)
  env.AETHERFS_HOME=join(dir,"home")
  const origin=repo(join(dir,"origin"))
  const w=multi ? afs("spawn","--name","two") : afs("spawn","--git",origin)
  const id=w.workspace.ws_id, root=w.paths.work
  if(multi){
    afs("repo","add","--ws",id,"--rel","repos/first","--origin",repo(join(dir,"other")))
    afs("repo","add","--ws",id,"--rel","repos/second","--origin",origin)
  }
  const p=multi?join(root,"repos/second"):root
  const commit=()=>{fs.writeFileSync(join(p,"a"),"new");git(p,"commit","-qam","unique")}
  const current=git(p,"branch","--show-current")
  const ignored=join(p,"local-data","note.md")
  const report=join(w.paths.outputs,"report.md")
  const target=join(dir,"export")
  switch(name){
  case "clean":break
  case "alias":git(p,"branch","another","HEAD");break
  case "dirty":fs.writeFileSync(join(p,"a"),"edited");break
  case "commit":commit();break
  case "stash":
    for(const v of ["one","two"]){fs.writeFileSync(join(p,"a"),v);git(p,"stash","push","-qm",v)}
    break
  case "branch": case "tag":
    git(p,"checkout","-qb","side");commit();git(p,"checkout","-q",current)
    if(name==="tag"){git(p,"tag","unique","side");git(p,"branch","-D","side")}
    break
  case "ignored":fs.mkdirSync(join(p,"local-data"));fs.writeFileSync(ignored,"my notes");break
  case "historical":
    fs.writeFileSync(join(p,"a"),"draft")
    afs("checkpoint","--ws",id,"-m","draft")
    fs.writeFileSync(join(p,"a"),"original")
    break
  default:{
    const code=!name.startsWith("report")
    const output=!code || name==="only-report"
    if(code)commit()
    if(output){fs.writeFileSync(report,"report");afs("publish","--ws",id,"report.md","--title","report")}
    if(name==="report-published")break
    const delivery=afs("delivery","create","--ws",id,"--title","v1").delivery.delivery_id
    if(name==="frozen")break
    if(name==="revoked"){afs("delivery","revoke",delivery);break}
    const args=["apply","--delivery",delivery]
    const plan=afs(...args,"--dry-run",...(output?["--target",target]:["--branch","review"]))
    assert.equal(plan.confirmable,true)
    if(name==="preview")break
    afs(...args,"--confirm",plan.plan_id)
    if(name==="merged")git(origin,"merge","-q","--ff-only","review")
    if(["merged","lost"].includes(name))git(origin,"branch","-D","review")
    if(name==="report-moved")fs.renameSync(target,target+"-moved")
    if(name==="report-changed"){
      fs.chmodSync(join(target,"report.md"),0o600)
      fs.writeFileSync(join(target,"report.md"),"changed")
    }
  }}
  if(multi)afs("checkpoint","--ws",id,"-m","multi")
  const before=identity(p), source=identity(origin)
  const expected=["alias","clean","applied","merged","report-exported"].includes(name)?0:3
  const check=run("remove","--ws",id,"--dry-run")
  const actual=run("remove","--ws",id)
  assert.deepEqual(identity(origin),source)
  const exists=fs.existsSync(p)
  if(exists){
    assert.deepEqual(identity(p),before)
    if(name==="ignored")assert.equal(fs.readFileSync(ignored,"utf8"),"my notes")
    if(name.startsWith("report")||name==="only-report")assert.equal(fs.readFileSync(report,"utf8"),"report")
  }
  const preview=check.status===0 ? JSON.parse(check.stdout) : null
  const ok=actual.status===expected && (expected===3)===exists && (!preview || preview.can_delete_directly===!expected)
  return {name,multi,expected,actual:actual.status,preserved:exists,preflight:preview?.blocked_reason??null,ok}
}
try{
  env.AETHERFS_HOME=join(tmp,"build")
  const v=run("version","--build-only")
  const build=v.status===0?JSON.parse(v.stdout):execFileSync(bin,["--version"],{env,cwd:tmp,encoding:"utf8"}).trim()
  const records=[]
  for(const mode of [false,true]){
    const names=["clean","alias","dirty","commit","stash","branch","tag","ignored"]
    if(!mode)names.push("historical","frozen","preview","revoked","applied","merged","lost","only-report",
      "report-published","report-exported","report-changed","report-moved")
    for(const name of names)records.push(sample(name,mode))
  }
  console.log(JSON.stringify({build,sha256:createHash("sha256").update(fs.readFileSync(bin)).digest("hex"),platform:os.platform(),arch:os.arch(),records},null,2))
  if(records.some(r=>!r.ok))process.exitCode=1
}finally{fs.rmSync(tmp,{recursive:true,force:true})}
