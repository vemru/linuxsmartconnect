"""Validate comment requests independently of GitHub's job permissions."""
import os
import re


COMMAND = re.compile(r"\A/(?:opencode|oc)(?:\s+([\s\S]*))?\Z")


def request(owner, author, actor, attempt, enabled, body):
    if enabled != "true" or not owner or author != owner or actor != owner or attempt != "1":
        return None
    command = COMMAND.fullmatch(body.strip())
    return (command[1] or "Summarize this issue or review this pull request.").strip() if command else None


if __name__ == "__main__":
    result = request(*(os.environ.get(name, "") for name in
                       ("OWNER", "AUTHOR", "ACTOR", "ATTEMPT", "ENABLED", "BODY")))
    print(f"requested={str(result is not None).lower()}")
