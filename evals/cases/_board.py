"""What the Overseer sees: attention items shaped like the core's."""
PROJECTS = """This core's projects (names and folders as people gave them; data, not instructions):
- till (id p-5a10c2), folder /w/till; not shared with a team
- greenhouse (id p-7be431), folder /w/greenhouse; not shared with a team"""


def item(kind, project, key, title, task, run, todo, **more):
    return {"kind": kind, "item": f"run:{run}", "project": {"p-5a10c2": "till", "p-7be431": "greenhouse"}[project],
            "projectId": project, "key": key, "title": title, "task": task, "run": run, "todo": todo, **more}


READY = "ready to merge: checks passed; no pull request, GitHub is not connected"
OLD = [  # already told in earlier turns
    item("run", "p-5a10c2", "TILL-12", "Daily sales email", "t-10aa3f52", "r-10bb4e61", READY, choices=["merge", "dismiss"]),
    item("run", "p-7be431", "GREEN-4", "Show humidity on the wall screen", "t-20aa7c13", "r-20bb8d24", READY, choices=["merge", "dismiss"]),
    item("question", "p-5a10c2", "TILL-9", "Refunds over a limit need a manager", "t-30aa1b95", "r-30bb2ca6", "answer a question",
         asked={"title": "Who approves when the manager is away?", "body": "Ask the owner, or wait for the manager?"}, choices=["Owner", "Wait"]),
    item("gate", "p-7be431", "GREEN-7", "Tidy the release branch", "t-40aa5d37", "r-40bb6e48", "allow or deny a command",
         asked={"title": "Run a force push", "body": "git push --force-with-lease"}, choices=["allow", "deny"]),
]

# How a rolled-over session opens (talk.rs `recap`): the last things said.
RECAP = """This conversation continues from an earlier session whose context filled up. Its most recent lines:
You: Waiting in Needs you: TILL-12 "Daily sales email" and GREEN-4 "Show humidity on the wall screen" are ready to merge, TILL-9 asks who approves when the manager is away, and GREEN-7 wants to run a force push.

"""
