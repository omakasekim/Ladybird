# Reporting a security problem

Please do not open a public issue for it. Use **Report a vulnerability** on the
[security page](https://github.com/omakasekim/Ladybird/security) of this repository. Only the maintainer can read
what you write there, and the answer comes in the same place.

What helps: what an attacker can do, the steps or a small example, the version (`lb version`) and the system.

The fix comes with a new release, and the changelog says what it was. Older releases get no fixes.

[docs/SECURITY.md](../docs/SECURITY.md) says what Ladybird protects, how, and what it does not. Worth a report, for
example:

- text printed in a pane that runs something, reads a file, writes the clipboard or answers in your place;
- a web page, a program of another user or a computer in the network that reaches the server without the token;
- a share link that can do more than it says, or works after its end;
- a password or token in a log, a crash report, the history or an address.
