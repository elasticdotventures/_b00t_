---
tail the logs you gate: a CI step that redirects tool output into a log inside the runner's 700 home dies with an opaque exit code. On failure tail the log to stderr (|| { rc=$?; tail -n 40 log >&2; exit $rc; }) so the job log carries the real error.
