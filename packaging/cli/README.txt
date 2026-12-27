RChat command-line client

Compare this archive's SHA-256 with the SHA256SUMS file from the same release.
Copy rchat-cli (rchat-cli.exe on Windows) to a directory on your PATH.
The man directory contains the reference pages. The completions directory
contains scripts for Bash, Zsh, Fish, PowerShell and Elvish. You can also
generate them with rchat-cli completion followed by the shell name.

List commands and available API operations offline.

  rchat-cli --help
  rchat-cli version --verbose
  rchat-cli api
  rchat-cli api --tag Letters

Check the verbose version output for the server and embedded web client.
Release builds include both. Run rchat-cli web for a browser app that
connects to an existing instance. Open the printed address and sign in
separately. Run rchat-cli serve --help to see how to host your own instance.

Replace chat.example and alice with your instance and username.

  rchat-cli --instance chat.example account login alice
  rchat-cli whoami
  rchat-cli account list
  rchat-cli account logout

Enter passwords and authenticator codes at the prompts. Keep the local data
folder private. Choose an account with rchat-cli account use <account-id>.

https://github.com/RobbyV2/RChat
