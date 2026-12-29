// Run against the raw executable. All writable paths are inside a fresh test directory.
import assert from "node:assert/strict"
import fs from "node:fs"
import os from "node:os"
import path from "node:path"
import {createHash} from "node:crypto"
import {spawn, execFileSync} from "node:child_process"

const join = path.join
const [executable, previous, ...sources] = process.argv.slice(2)
const bin = fs.realpathSync(executable)
const base = fs.realpathSync(fs.mkdtempSync(join(os.tmpdir(), "afs-rc-")))
const env = { ...process.env, AETHERFS_HOME:join(base, "home"), GIT_CONFIG_GLOBAL:"/dev/null",
  GIT_CONFIG_NOSYSTEM:"1", GIT_TERMINAL_PROMPT:"0", GIT_AUTHOR_NAME:"RC",
  GIT_AUTHOR_EMAIL:"rc@example.invalid", GIT_COMMITTER_NAME:"RC", GIT_COMMITTER_EMAIL:"rc@example.invalid"}
for (const key of Object.keys(env)) {
  if (/^GIT_(DIR|COMMON_DIR|WORK_TREE|INDEX_FILE|OBJECT_DIRECTORY|ALTERNATE_OBJECT_DIRECTORIES|CONFIG_(KEY|VALUE|COUNT|PARAMETERS))/.test(key)
    || /^AETHERFS_(SESSION|MANAGED|SOCKET|WS_)/.test(key)) delete env[key]
}
const run = (program,args,opts={}) => execFileSync(program,args,{
  cwd:base, env, timeout:180000, encoding:"utf8", maxBuffer:64*1024*1024, ...opts}).trim()
const at = (program,home,...args) => JSON.parse(run(program, ["--json",...args],{env:{...env,AETHERFS_HOME:home}}))
const afs = (...args)=>at(bin,env.AETHERFS_HOME,...args)
const sql = (home,q)=>{
  const db=join(home,"meta.db")
  assert.ok(home.startsWith(base+"/") && fs.existsSync(db))
  return run("/usr/bin/sqlite3",[db,"PRAGMA query_only=ON; "+q])
}
const last = id=>afs("status","--ws",id).workspace.head_snapshot_id
const file = p=>fs.readFileSync(p,"utf8")
const repairTwice = ()=>{
  for(let i=0;i<2;i++){
    const r=afs("repair")
    assert.deepEqual(r.errors,[])
    if(i===1) assert.equal(r.completed+r.restored+r.rolled_back,0)
  }
}
const launch = args=>{
  const child=spawn(bin,["--json","--json-errors",...args],{env,cwd:base,timeout:120000})
  let output="",error=""
  child.stdout.on("data",d=>output+=d)
  child.stderr.on("data",d=>error+=d)
  const done=new Promise((resolve,reject)=>{
    child.on("error",reject)
    child.on("close",(code,signal)=>resolve({code,signal,output,error}))
  })
  return {child,done}
}

async function killInStage(args,prefix){
  const {child,done}=launch(args)
  const dir=join(env.AETHERFS_HOME,"tmp")
  const deadline=Date.now()+30000
  try {
    while(Date.now()<deadline && child.exitCode===null){
      const name=fs.readdirSync(dir).find(n=>n.startsWith(prefix))
      if(name && fs.existsSync(join(dir,name,"work"))){
        assert.ok(child.kill("SIGKILL"))
        assert.equal((await done).signal,"SIGKILL")
        return
      }
      await new Promise(resolve=>setTimeout(resolve,2))
    }
    assert.fail("never observed staging for "+prefix)
  } finally {
    if(child.exitCode===null && !child.signalCode) child.kill("SIGKILL")
    await done
  }
}

async function isolateWriters(){
  const a=afs("spawn","--name","first")
  const b=afs("spawn","--name","second")
  const id=a.workspace.ws_id, other=b.workspace.ws_id
  const ready=join(a.paths.work,"ready"), stop=join(a.paths.work,"stop")
  const running=launch(["run","--ws",id,"--","/bin/sh","-c",
    'echo A > shared; touch ready; while [ ! -f stop ]; do sleep 0.1; done'])
  try {
    const deadline=Date.now()+15000
    while(!fs.existsSync(ready)){
      assert.ok(Date.now()<deadline && running.child.exitCode===null,"first writer failed to start")
      await new Promise(r=>setTimeout(r,15))
    }
    const second=await launch(["run","--ws",id,"--","/bin/sh","-c","echo B > shared"]).done
    assert.equal(second.code,3,second.output+second.error)
    assert.equal(JSON.parse(second.output).error.code,"WORKSPACE_BUSY")
    assert.equal(afs("context","--ws",id).managed,true)
    assert.equal(file(join(a.paths.work,"shared")).trim(),"A")
    const denial=await launch(["run","--ws",other,"--allow-write",a.paths.work,"--","/usr/bin/true"]).done
    assert.equal(denial.code,3)
    assert.equal(JSON.parse(denial.output).error.code,"ALLOW_WRITE_DENIED")
    afs("run","--ws",other,"--","/bin/sh","-c","echo B > shared; echo reviewed > artifacts/out")
    assert.equal(file(join(b.paths.work,"shared")).trim(),"B")
    afs("publish","--ws",other,"out","--title","report")
    const frozen=afs("delivery","create","--ws",other,"--title","review")
    const args=["apply","--delivery",frozen.delivery.delivery_id]
    const target=join(base,"sibling-export")
    const plan=afs(...args,"--target",target,"--dry-run")
    assert.ok(afs(...args,"--confirm",plan.plan_id).applied)
    assert.equal(file(join(target,"out")).trim(),"reviewed")
    assert.equal(afs("context","--ws",id).managed,true)
  } finally {
    fs.writeFileSync(stop,"")
    const end=await running.done
    assert.equal(end.code,0,end.output+end.error)
  }
  assert.equal(afs("context","--ws",id).managed,false)
  console.log("PASS  one writer, independent sibling edit and confirmation, protected extra grants, accurate session lifetime")
}

async function coldEnv(){
  const source=join(base,"deps")
  fs.mkdirSync(source)
  for(let i=0;i<800;i++) fs.writeFileSync(join(source,String(i)),"module "+i)
  const build=["env","build","--source",source,"--kind","npm","--key","same-key"]
  const responses=await Promise.all(Array.from({length:4},()=>launch(build).done))
  const ids=new Set(responses.map(r=>{
    assert.equal(r.code,0,r.output+r.error)
    return JSON.parse(r.output).env_id
  }))
  assert.equal(ids.size,1)
  const envId=Array.from(ids)[0]
  const ws=afs("spawn","--env",envId)
  const id=ws.workspace.ws_id
  const snap=afs("checkpoint","--ws",id,"-m","dependency").snapshot.snap_id
  assert.deepEqual(afs("diff","--ws",id,"--from",snap,"--to",snap).files,[])
  afs("dehydrate","--ws",id)
  afs("gc","--include-env","--apply")
  afs("rehydrate","--ws",id)
  assert.equal(file(join(ws.paths.work,"node_modules","17")),"module 17")
  console.log("PASS  four process cold env build, external dependency diff, GC, verified restore")
}

async function stress(){
  const ws=afs("spawn","--name","stress")
  const id=ws.workspace.ws_id
  const work=ws.paths.work
  const important=join(work,"important")
  fs.writeFileSync(important,"v1")
  for(let i=0;i<350;i++) fs.writeFileSync(join(work,"f"+i),"file "+i)
  const cmd=["checkpoint","--ws",id,"-m","test"]
  const initial=afs(...cmd).snapshot.snap_id
  const concurrent=await Promise.all(Array.from({length:8},()=>launch(cmd).done))
  const links=new Map()
  for(const {code,output,error} of concurrent){
    assert.equal(code,0,output+error)
    const {snapshot,new_blobs}=JSON.parse(output)
    assert.equal(new_blobs,0)
    links.set(snapshot.snap_id,snapshot.parent_snap_id)
  }
  let head=last(id)
  for(let i=0;i<8;i++){
    assert.ok(links.has(head))
    const parent=links.get(head)
    links.delete(head)
    head=parent
  }
  assert.equal(head,initial)
  const final=last(id)
  fs.writeFileSync(important,"v2")
  await killInStage(cmd,"capture-")
  repairTwice()
  assert.equal(last(id),final)
  assert.equal(file(important),"v2")
  await killInStage(["rollback","--ws",id,"--to",initial],"rollback-")
  repairTwice()
  assert.equal(last(id),final)
  assert.equal(file(important),"v2")
  afs("dehydrate","--ws",id)
  await killInStage(["rehydrate","--ws",id],"rehydrate-")
  repairTwice()
  assert.ok(!fs.existsSync(work))
  afs("rehydrate","--ws",id)
  assert.equal(file(important),"v2")
  afs("rollback","--ws",id,"--to",initial)
  assert.equal(file(important),"v1")
  assert.equal(sql(env.AETHERFS_HOME,"PRAGMA integrity_check"),"ok")
  console.log("PASS  8 concurrent checkpoints form one chain, SIGKILL during capture, rollback and rehydrate, double repair")
}

function digest(dir){
  let count=0
  const h=createHash("sha256")
  function visit(rel){
    const p=join(dir,rel), s=fs.lstatSync(p)
    h.update(JSON.stringify([rel,s.mode,s.size,s.mtimeMs]))
    if(s.isSymbolicLink()) h.update(fs.readlinkSync(p))
    else if(s.isDirectory()) for(const entry of fs.readdirSync(p).sort()) visit(join(rel,entry))
    else if(s.isFile()){count++; h.update(fs.readFileSync(p))}
    else assert.fail("unsupported source file")
  }
  visit("")
  return {count,sha256:h.digest("hex")}
}

function upgrade(){
  const old=fs.realpathSync(previous)
  const home=join(base,"upgrade")
  const ws=at(old,home,"spawn","--name","upgrade")
  const id=ws.workspace.ws_id
  const p=join(ws.paths.work,"upgrade.txt")
  fs.writeFileSync(p,"previous")
  const snap=at(old,home,"checkpoint","--ws",id,"-m","original").snapshot.snap_id
  const draft=join(ws.paths.work,"scratch","local.txt")
  fs.writeFileSync(draft,"legacy scratch")
  const priorSchema=sql(home,"PRAGMA user_version")
  assert.ok(["2","3","4","5"].includes(priorSchema))
  const saved=join(base,"backup")
  run("/bin/cp",["-Rp",home,saved])
  const before=digest(saved)
  at(bin,home,"status")
  assert.equal(sql(home,"PRAGMA user_version"),String(at(bin,home,"version").schema_max))
  const backups=fs.readdirSync(join(home,"backups")).filter(n=>n.startsWith("meta-v"+priorSchema+"-"))
  assert.equal(backups.length,1)
  const backup=join(home,"backups",backups[0])
  assert.equal(run("/usr/bin/sqlite3",["-readonly",backup,"PRAGMA user_version"]),priorSchema)
  at(bin,home,"dehydrate","--ws",id)
  at(bin,home,"rehydrate","--ws",id)
  assert.equal(file(p),"previous")
  assert.equal(fs.existsSync(draft),priorSchema==="2")
  if(priorSchema==="2") assert.equal(file(draft),"legacy scratch")
  assert.deepEqual(digest(saved),before)
  fs.renameSync(home,join(base,"upgraded"))
  fs.renameSync(saved,home)
  at(old,home,"status")
  assert.equal(sql(home,"PRAGMA user_version"),priorSchema)
  assert.equal(sql(home,"SELECT head_snapshot_id FROM workspaces WHERE ws_id='"+id+"'"),snap)
  assert.equal(file(p),"previous")
  assert.equal(file(draft),"legacy scratch")
  console.log("PASS  v"+priorSchema+" to current with database backup, scratch policy, cold restore and same-path rollback")
}

function verifyProjects(){
  assert.equal(sources.length,3,"pass three standalone local Git repositories")
  const src=sources.map(p=>fs.realpathSync(p))
  const before=src.map(digest)
  const root=join(base,"origins")
  fs.mkdirSync(root)
  const names=["repo-a","repo-b","repo-c"]
  const git=(dir,...args)=>run("git",["-C",dir,...args])
  try {
    for(const [i,source] of src.entries()){
      assert.ok(fs.lstatSync(join(source,".git")).isDirectory())
      const copy=join(root,names[i])
      run("/bin/cp",["-Rp",source,copy])
      const dot=join(copy,".git")
      for(const rel of ["commondir","objects/info/alternates","worktrees"]){
        assert.ok(!fs.existsSync(join(dot,rel)),"use standalone Git repositories")
      }
      assert.ok(!fs.lstatSync(join(dot,"config")).isSymbolicLink())
      // Only the copied object database and local refs are needed for the rehearsal.
      const config=file(join(dot,"config"))
      assert.ok(!/^\s*(worktree|hooksPath|fsmonitor|includeIf|alternates)\s*=/im.test(config))
      assert.ok(!/^\s*\[(include|includeIf|filter)\b/im.test(config))
      assert.equal(fs.realpathSync(git(copy,"rev-parse","--show-toplevel")),copy)
      assert.equal(fs.realpathSync(git(copy,"rev-parse","--absolute-git-dir")),dot)
      git(copy,"config","core.hooksPath","/dev/null")
      git(copy,"config","commit.gpgsign","false")
      assert.equal(git(copy,"status","--porcelain"),"","source copy must be clean")
    }
    const heads=names.map(n=>git(join(root,n),"rev-parse","HEAD"))
    const start=Date.now()
    const id=afs("project","create","RC rehearsal","--root",root).project.default_ws_id
    const work=join(env.AETHERFS_HOME,"workspaces",id,"work")
    const spawnMs=Date.now()-start
    const started=Date.now()
    const first=afs("checkpoint","--ws",id,"-m","baseline")
    const initialMs=Date.now()-started
    const repeated=Date.now()
    const next=afs("checkpoint","--ws",id,"-m","unchanged")
    const repeatMs=Date.now()-repeated
    assert.equal(next.new_blobs,0)
    for(const [i,n] of names.entries()) assert.equal(git(join(work,n),"rev-parse","HEAD"),heads[i])
    const rel="afs-rc-rehearsal.txt"
    for(const n of names) assert.ok(!fs.existsSync(join(work,n,rel)))
    fs.writeFileSync(join(work,names[0],rel),"committed A")
    git(join(work,names[0]),"add","--",rel)
    git(join(work,names[0]),"commit","-qm","RC rehearsal")
    fs.writeFileSync(join(work,names[1],rel),"uncommitted B")
    const note="rc-rehearsal.md"
    fs.writeFileSync(join(work,"artifacts",note),"published v1")
    afs("publish","--ws",id,note,"--title","RC","--kind","doc")
    const frozen=afs("delivery","create","--ws",id,"--title","RC")
    const delivery=frozen.delivery.delivery_id
    const snapshot=frozen.delivery.snapshot_id
    fs.writeFileSync(join(work,names[1],rel),"after freeze")
    fs.writeFileSync(join(work,"artifacts",note),"draft v2")
    const fork=afs("fork","--from",snapshot)
    assert.equal(file(join(fork.paths.work,names[1],rel)),"uncommitted B")
    const apply=["apply","--delivery",delivery]
    const plan=afs(...apply,"--dry-run")
    assert.deepEqual(plan.files,[names[0]+"/"+rel,names[1]+"/"+rel])
    const projection=afs("view","code","--delivery",delivery)
    assert.equal(file(join(projection.path,names[1],rel)),"uncommitted B")
    const result=afs(...apply,"--confirm",plan.plan_id)
    assert.ok(afs(...apply,"--confirm",plan.plan_id).already_applied)
    assert.equal(git(join(root,names[0]),"show",result.branch+":"+rel),"committed A")
    assert.equal(git(join(root,names[1]),"show",result.branch+":"+rel),"uncommitted B")
    assert.equal(git(join(root,names[2]),"branch","--list",result.branch),"")
    const out=join(base,"report")
    const report=afs(...apply,"--target",out,"--dry-run")
    afs(...apply,"--confirm",report.plan_id)
    assert.equal(file(join(out,note)),"published v1")
    afs("dehydrate","--ws",id)
    afs("gc","--apply")
    afs("rehydrate","--ws",id)
    assert.equal(file(join(work,names[1],rel)),"after freeze")
    assert.equal(file(join(work,"artifacts",note)),"draft v2")
    afs("rollback","--ws",id,"--to",first.snapshot.snap_id)
    for(const [i,n] of names.entries()){
      for(const dir of [join(root,n),join(work,n)]){
        assert.equal(git(dir,"rev-parse","HEAD"),heads[i])
        assert.equal(git(dir,"status","--porcelain"),"")
      }
    }
    repairTwice()
    console.log("PASS  real copies: project, checkpoint, fork, frozen code + report, apply twice, GC, restore and rollback")
    console.log(JSON.stringify({spawnMs,initialMs,repeatMs,files:first.snapshot.file_count,
      bytes:first.snapshot.total_logical_bytes,unchangedNewBlobs:next.new_blobs}))
  } finally {
    assert.deepEqual(src.map(digest),before)
    console.log("PASS  all three originals unchanged, files including Git metadata:",before.map(o=>o.count))
  }
}

try {
  await stress()
  await isolateWriters()
  await coldEnv()
  if(previous && previous!=="-") upgrade()
  if(sources.length) verifyProjects()
} finally {
  fs.rmSync(base,{recursive:true,force:true})
}
