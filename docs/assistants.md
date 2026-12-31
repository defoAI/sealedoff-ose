# AI agents and assistants

There are two ways, and they do opposite things.

- [An agent inside a Space](#an-agent-inside-a-space) is held by that Space. Use this if you worry about what an agent can
  reach.
- [An assistant that manages your Spaces](#an-assistant-that-manages-your-spaces) runs on your Mac and is not held by
  anything.

## An agent inside a Space

**Use this if you worry about what an agent can reach.** Claude Code then has that Space's files, not your Mac's. To get it
working on a project of yours, install SealedOff from [sealedoff.app](https://sealedoff.app) and finish its first start, which
takes several minutes. Using it for work, a trial included, needs a [licence](https://sealedoff.app/licence/) first.

1. In SealedOff, open **Kits › Development** and press **Add to a new Space**. It brings Claude Code, VSCodium, Git with LFS,
   GitHub's command line, Node.js with npm, Python with pip, ripgrep, SSH and Firefox. *Let it work without stopping to
   ask* is on: turn it off to approve each step.
2. When it is ready, press **Open Claude Code** and sign in to Claude, in the Space's own Firefox.
3. Leave Claude with `/exit`. The window is now a terminal in the Space. Get your project and tell Git who you are:

   ```bash
   gh auth login
   gh repo clone <owner>/<project> ~/projects/<project>
   git config --global user.name "<your name>"
   git config --global user.email "<your address>"
   ```

   `gh auth login` asks a few questions: choose *GitHub.com*, *HTTPS*, *Yes* to sign Git in too, and the web browser. That
   sign-in reaches every repository that you can reach, not only this one.

4. Close the window and open Claude Code again. It starts in your project if that is the only one.
5. Have it commit and push. That is how work gets out.

Good to know:

- **It has the whole internet, unless you hold the Space to a list of websites.** It can be misled by what it reads, and can
  use and send out everything in its Space, your GitHub sign-in too. Keep one project in each Space.
- **A project can come from your Mac too.** *Bring a project from your Mac* copies its folder into `~/projects`, with `.git`
  and the other hidden files. Take out passwords and keys first. Nothing hidden comes back: work gets out by a push.
- **A project from your Mac may use SSH for GitHub.** The sign-in above is for HTTPS. If `git remote -v` shows
  `git@github.com:`, type `git remote set-url origin https://github.com/<owner>/<project>.git` in the project.
- **You can go back.** SealedOff keeps a copy of the Space's files before Claude works without asking.
- **Give each project a Space of its own,** and sign in there again. A template made from a Space that held a project passes
  that project on. *Clone* with *Apps only* makes the next one with the same apps and settings, and nothing of the project.
- **Claude can't install system tools,** because no app in a Space is an administrator. It tells you what it needs, such as
  `libpq-dev`. Paste that into *Add an app* and restart the Space.
- **Docker and PostgreSQL are kits too.** Add them to the same Space. `docker compose up` works without `sudo`, only with
  images made for Arm, and no container is an administrator of the Space.
- **A server in a Space can be opened only in the Space's own browser.** Your Mac's browser can't reach it.

## An assistant that manages your Spaces

This lets a program on your Mac, such as Claude Code, look at your Spaces and change them. **It does not confine that
program.**

1. In SealedOff, open **Settings › Assistants** and turn on *Let assistants connect*.
2. Copy the line it shows and run it. For Claude Code it has this form:

   ```bash
   claude mcp add sealedoff -- "<path that SealedOff shows>/sealedoff-ask" mcp
   ```

3. When it connects, your Mac asks for Touch ID.

| Through SealedOff, an assistant can | You are asked for |
| --- | --- |
| See your Spaces' names, settings, website lists, apps, templates and snapshot times, and SealedOff's own settings | Touch ID, once for each connection |
| Make a setting stricter, make an ordinary new Space or a firewall, open an app in a running Space | Nothing more |
| Loosen a setting or a firewall, change one that a running Space goes through, start or stop a Space, install apps, delete | A yes to a question that lists every change, then Touch ID |
| See passwords, what is inside a Space, or a capture of what it sends | It can't |

What it sees goes to the company that makes it. SealedOff can't tell you which program is asking to connect, so say yes only
when you expect it. A program on your Mac can still read your Mac's own files, and one that controls your screen can press
buttons as you do. [The assistant's guide](../crates/ask/GUIDE.md).

From a shell, the same tool works without an assistant: [the command line](command-line.md).

[← docs](README.md)
