# Pull requests and testing

Do not push directly to `main` or `master` unless the user explicitly requests it.
Commit changes on a separate branch, open a pull request, and wait for CI to finish.
When an agent merges a pull request, it must automatically delete the remote source branch after confirming that the branch can be safely deleted.
Report the results to the user.

without specific requesting, the code / readme / pr should be maintained in English for better communication
