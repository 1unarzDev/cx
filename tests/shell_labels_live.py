#!/usr/bin/env python3
"""Real Fish/tmux command labels: short builtins, no arguments, same terminal."""
import os,pathlib,tempfile,subprocess,json,time,sys
binary=str(pathlib.Path(sys.argv[1]).resolve())
with tempfile.TemporaryDirectory(prefix='cx-fish-label-', ignore_cleanup_errors=True) as tmp:
 root=pathlib.Path(tmp);env=dict(os.environ,HOME=str(root),XDG_STATE_HOME=str(root/'state'),SHELL='/usr/bin/fish',TERM='xterm-256color');env.pop('TMUX',None);env.pop('TMUX_PANE',None)
 sock=str(root/'state/cx/managed.sock')
 try:
  s=json.loads(subprocess.check_output([binary,'new','--directory',tmp],env=env))
  time.sleep(.5)
  fresh=next(x for x in json.loads(subprocess.check_output([binary,'sessions'],env=env)) if x['id']==s['id'])
  assert fresh['name']=='New shell',fresh['name']
  assert s['name']=='New shell',s['name']
  # Type only once Fish drew its prompt: keys sent while it still starts (a loaded
  # host) run before its preexec hook exists, and the label never comes.
  deadline=time.monotonic()+10
  while not subprocess.run(['tmux','-S',sock,'capture-pane','-p','-t',s['id']],capture_output=True,text=True).stdout.strip():
   assert time.monotonic()<deadline,'fish never drew its prompt'
   time.sleep(.1)
  time.sleep(.3)
  subprocess.check_call(['tmux','-S',sock,'send-keys','-t',s['id'],'echo synthetic-secret-label-test','Enter'],stdout=subprocess.DEVNULL)
  deadline=time.monotonic()+8
  while time.monotonic()<deadline:
   records=json.loads(subprocess.check_output([binary,'sessions'],env=env));found=next(x for x in records if x['id']==s['id'])
   if found['name']=='last: echo':break
   time.sleep(.1)
  assert found['name']=='last: echo',found['name'];assert 'synthetic-secret' not in json.dumps(records)
  assert all(found[k]==s[k] for k in ['id','pid','started','boot_id','socket'])
  print(json.dumps(dict(result='PASS',shell='Fish',last_builtin='echo',same_terminal_identity=True,arguments_excluded=True)))
 finally:subprocess.run(['tmux','-S',sock,'kill-server'],stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
