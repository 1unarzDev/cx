#!/usr/bin/env python3
"""Real New card keys (Files `!` Enter), safe cancel, shell attachment (`s`) and home scope; owned state."""
import fcntl,json,os,pathlib,pty,select,struct,subprocess,sys,tempfile,termios,time
import pyte
binary=str(pathlib.Path(sys.argv[1]).resolve())
with tempfile.TemporaryDirectory(prefix='cx-session-chooser-', ignore_cleanup_errors=True) as tmp:
 root=pathlib.Path(tmp);(root/'.local/bin').mkdir(parents=True);(root/'.local/bin/cx').symlink_to(binary)
 state=root/'state/cx';state.mkdir(parents=True);name='viewer-restart-123-789.json'
 snapshot=dict(schema=1,expires_at=int(time.time())+300,device_ids=['local'],device=1,focus='Devices',view='Work',selected=0,side_selected=0,search='',browser=None,other_browser=None,destination_active=False,conflict=2,launch_provider=None,clipboard=None,submitted={})
 path=state/name;path.write_text(json.dumps(snapshot));path.chmod(0o600)
 # No agent here: stand-ins that fail shadow any claude/codex installed on this machine.
 (root/'bin').mkdir()
 for agent in ('claude','codex'):(root/'bin'/agent).write_text('#!/bin/sh\nexit 1\n');(root/'bin'/agent).chmod(0o700)
 env=dict(os.environ,HOME=tmp,XDG_STATE_HOME=str(root/'state'),SHELL='/bin/bash',TERM='xterm-256color',PATH=str(root/'bin')+os.pathsep+os.environ['PATH']);env.pop('TMUX',None);env.pop('TMUX_PANE',None)
 master,slave=pty.openpty();before=termios.tcgetattr(slave);fcntl.ioctl(slave,termios.TIOCSWINSZ,struct.pack('HHHH',24,100,0,0))
 def tty():os.setsid();fcntl.ioctl(slave,termios.TIOCSCTTY,0)
 proc=subprocess.Popen([binary,'restart',name],env=env,stdin=slave,stdout=slave,stderr=slave,preexec_fn=tty)
 class Screen(pyte.Screen):
  def report_device_status(self,*args,**kwargs):pass
 screen=Screen(100,24);stream=pyte.Stream(screen)
 def read(seconds=.3):
  end=time.monotonic()+seconds
  while time.monotonic()<end:
   if select.select([master],[],[],.02)[0]:stream.feed(os.read(master,65536).decode('utf-8','replace'))
 def send(s):os.write(master,s);read()
 def wait(predicate):
  end=time.monotonic()+12
  while not predicate() and time.monotonic()<end:read(.1)
  assert predicate(),'\n'.join(screen.display)
 def text():return '\n'.join(screen.display)
 def sessions():return json.loads(subprocess.check_output([binary,'sessions'],env=env))
 try:
  # The device's screen; its files (home), where `!` Enter opens the New card.
  card=lambda:'New ·' in text() and 'Shell' in text()
  read(1);send(b'f');read(1);send(b'!\r');wait(card)
  # (Devcontainer is offered once this device's capabilities arrive: containers-v1.)
  assert 'Claude' not in text() and 'Codex' not in text(), text()
  assert not sessions(),'n created a session before a profile choice'
  def selected(label):
   for y,line in enumerate(screen.display):
    x=line.find(label)
    if x>=0:return screen.buffer[y][x].bold
   return False
  send(b'gg');wait(lambda:selected('Shell'))
  send(b'l');send(b'\x1b[D');send(b'\x1b[C');send(b'h')
  send(b'\x1b');wait(lambda:not card());assert not sessions()
  if ' NOR ' not in text():send(b'f');read(.5)  # an Esc from Files is the device's screen
  send(b'!\r');wait(card);send(b's')
  wait(lambda:len(sessions())==1);created=sessions()[0];assert created['provider']=='shell' and pathlib.Path(created['directory'])==root
  wait(lambda:'Ctrl+\\' in text() or not card());read(1);send(b'printf "chooser-proof" > chooser-proof\n')
  wait(lambda:(root/'chooser-proof').exists());assert (root/'chooser-proof').read_text()=='chooser-proof'
  send(b'\x1c');read(.5);assert proc.poll() is None and len(sessions())==1
  # Detach lands on the session's device, its tile selected, where `W` watches it.
  send(b'W')
  def readonly():
   p=subprocess.run(['tmux','-S',str(state/'managed.sock'),'list-clients','-F','#{client_readonly}'],capture_output=True)
   return b'1' in p.stdout.splitlines()
  wait(readonly)
  send(b'printf changed > chooser-proof\n');read(.5)
  assert (root/'chooser-proof').read_text()=='chooser-proof','watch mode injected terminal input'
  send(b'\x1c');read(.5);assert proc.poll() is None
  send(b'\x03');proc.wait(timeout=5);assert proc.returncode==0 and termios.tcgetattr(slave)==before
 finally:
  if proc.poll() is None:proc.kill();proc.wait()
  # Its server and panes are gone before the folder is removed: an exiting shell
  # still writes its history there.
  sock=['tmux','-S',str(state/'managed.sock')]
  ours=subprocess.run(sock+['list-panes','-a','-F','#{pane_pid}'],capture_output=True,text=True).stdout.split()
  ours+=subprocess.run(sock+['display','-p','#{pid}'],capture_output=True,text=True).stdout.split()
  subprocess.run(sock+['kill-server'],stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
  end=time.monotonic()+5
  while time.monotonic()<end and any(os.path.exists(f'/proc/{p}') for p in ours):time.sleep(.05)
  os.close(master);os.close(slave)
print(json.dumps(dict(result='PASS',checks='Files New card filters unavailable profiles, s shell quick launch at home, native command, one detach, w read-only watch/input refusal and termios',scope='private CX state/tmux and owned shell')))
