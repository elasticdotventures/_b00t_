---
GitHub on: parses as true: In YAML 1.1 (ruby psych and similar) a workflow's on: key parses as boolean true:, so y['on'] is nil. Read it as y[true]. GitHub's own parser keeps on as a string.
