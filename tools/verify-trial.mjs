// macOS integration test. Uses only disposable Git repositories under a fresh directory.
import {execFileSync, spawnSync} from "node:child_process"
import fs from "node:fs"
import os from "node:os"
import path from "node:path"
import assert from "node:assert/strict"

const join = path.join
const archive = path.resolve(process.argv[2])
const scratch = fs.mkdtempSync(join(os.tmpdir(), "afs-trial-"))
const env = {...process.env, AFS_OPEN: "0", AFS_PORT: "0", GIT_CONFIG_NOSYSTEM: "1", GIT_CONFIG_GLOBAL: "/dev/null"}
delete env.AETHERFS_HOME
for (const key of ["GIT_WORK_TREE", "GIT_DIR", "GIT_COMMON_DIR", "GIT_INDEX_FILE", "GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES"]) delete env[key]
const run = (cwd, program, args, opts = {}) => execFileSync(program, args, {
  cwd, encoding: "utf8", env, timeout: 60000, ...opts
}).trim()
const mkdir = dir => {fs.mkdirSync(dir, {recursive: true}); return fs.realpathSync(dir)}
const repos = []
const servers = new Set()

function unpack(label) {
  const root = mkdir(join(scratch, label))
  if (fs.statSync(archive).isDirectory()) run(root,"/bin/cp",["-Rp",archive+"/.",root])
  else run(root, "/usr/bin/tar", ["-xzf", archive, "--strip-components=1"])
  for (const forbidden of ["trial-home", "rc-home", "trial-ui.pid", "demo-origin", "trial-ui.log"]) {
    assert.equal(fs.existsSync(join(root, forbidden)), false, forbidden)
  }
  const bin = join(root, "bin/afs")
  const rc=join(root,"bin/afs-rc")
  run(root,"/usr/bin/shasum",["-a","256","-c","SHA256SUMS"])
  for(const exe of [bin,rc]){
    const info=JSON.parse(fs.readFileSync(join(root,"BUILD.json")))
    assert.equal(run(root,exe,["--version"]),"afs "+info.version)
    assert.equal(info.channel,"stable")
    assert.deepEqual(JSON.parse(run(root,exe,["version","--build-only","--json"])),info)
    assert.equal(JSON.parse(run(root,exe,["--json","version"])).database_state,"missing")
    const blocked=spawnSync(exe,["--home",join(root,"unexpected"),"status"],{cwd:root,env})
    assert.equal(blocked.status,2)
  }
  assert.ok(!fs.existsSync(join(root,"rc-home")))
  const empty=JSON.parse(run(root,rc,["status","--json"]))
  assert.equal(empty.home,join(root,"rc-home"))
  assert.equal(empty.projects.length,0)
  assert.ok(!fs.existsSync(join(root,"trial-home")))
  assert.ok(!fs.existsSync(join(root,"unexpected")))
  const at = (cwd,...args) => JSON.parse(run(cwd, bin, ["--json",...args]))
  const afs = (...args) => at(root,...args)
  const state = afs("status")
  assert.equal(state.home, join(root, "trial-home"))
  assert.equal(state.projects.length, 1)
  const [ws, delivery] = fs.readFileSync(join(root, "trial-home/.demo"), "utf8").trim().split("\n")
  const info = afs("delivery", "show", delivery)
  for (const r of info.repos) {
    assert.equal(r.origin_path, join(root, "demo-origin", r.rel_path))
    if (r.candidate_bundle_path) {
      assert.ok(r.candidate_bundle_path.startsWith(root + "/trial-home/deliveries/"))
      assert.ok(fs.existsSync(r.candidate_bundle_path))
    }
  }
  const git = (r,...args) => run(join(root,"demo-origin",r), "git", args)
  const script = (name, options) => run(root, join(root,"scripts", name+"-trial-ui.sh"), [], options)
  const obj = {root,ws,delivery,afs,git,at,bin,script}
  repos.push(obj)
  return obj
}

function start(pkg,port="0") {
  const url = new URL(pkg.script("start", {env:{...env,AFS_PORT:port}}))
  servers.add(pkg)
  return url
}
function stop(pkg) {
  pkg.script("stop")
  servers.delete(pkg)
}
async function check(url) {
  const {status} = await fetch(new URL("/api/status"+url.search, url), {signal: AbortSignal.timeout(5000)})
  assert.equal(status, 200)
}

try {
  const a = unpack("A 第一个目录")
  const b = unpack("B other")
  const first = start(a)
  assert.ok(first.href === start(a).href, "restarting a running trial should reuse its URL")
  const second = start(b,first.port)
  assert.ok(first.port !== second.port)
  await check(first)
  await check(second)
  stop(a)
  await check(second)
  stop(b)
  console.log("PASS  independent homes, process identity, idempotent launch, port fallback and stop")

  const previewDir = mkdir(join(a.root, "preview here"))
  const confirmDir = mkdir(join(a.root, "confirm here"))
  const command = ["apply", "--delivery", a.delivery]
  const frozen = a.at(previewDir,...command,"--target","result","--dry-run")
  assert.equal(frozen.target_dir, join(previewDir,"result"))
  a.at(confirmDir,...command,"--confirm",frozen.plan_id)
  const note = fs.readFileSync(join(previewDir,"result/三仓验收报告.md"),"utf8")
  assert.match(note,/v1/)
  assert.ok(!fs.existsSync(join(confirmDir,"result")))
  console.log("PASS  relative destination frozen at preview, frozen report delivered across CWD change")

  const denied = spawnSync(a.bin,["apply","--ws",a.ws,"--patch",join(a.root,"bad.patch")],{env,cwd:a.root})
  assert.equal(denied.status, 3)
  assert.ok(!fs.existsSync(join(a.root,"bad.patch")))
  const plan = a.afs(...command,"--dry-run")
  assert.deepEqual(plan.files, ["repo-a/src/lib.rs","repo-b/src/lib.rs","repo-b/变更说明.md"])
  const projection = a.afs("view","code","--delivery",a.delivery)
  const result = a.afs(...command,"--confirm",plan.plan_id)
  for (const rel of plan.files) {
    const [repo,...rest] = rel.split("/")
    const blob = execFileSync("git", ["show", result.branch+":"+rest.join("/")], {
      cwd:join(a.root,"demo-origin",repo), env
    })
    assert.deepEqual(blob, fs.readFileSync(join(projection.path,rel)))
    assert.equal(b.git(repo,"branch","--list",result.branch),"")
  }
  assert.equal(a.git("repo-c","branch","--list",result.branch),"")
  assert.ok(a.afs(...command,"--confirm",plan.plan_id).already_applied)
  for (const x of repos) {
    for (const repo of ["repo-a","repo-b","repo-c"]) {
      assert.equal(x.git(repo,"status","--porcelain"),"")
      assert.equal(x.git(repo,"branch","--show-current"),"main")
    }
  }
  console.log("PASS  patch refusal, three repo projection, UTF-8 names, exact A+B commits, C and second instance untouched")
} finally {
  for (const pkg of servers) stop(pkg)
  fs.rmSync(scratch,{recursive:true,force:true})
}
