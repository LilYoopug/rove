-- Rove env log: test.lua, sandbox, offline, network off (answered 200), 2026-12-31 13:00 UTC
do return end -- Rove: this file is a log; delete this line to run it
-- Script test.lua: 878 B, sha256 5ba038dda14f. 14 events, 1 thread, 13 ms, ended: stopped.
-- Flags: none
-- Read it top to bottom: each statement is something the script did, in order. "L12" is the line in the script, "!!" marks what to check, and remote code and bodies show as size + sha256.
-- Replaying it (delete the guard line) makes the logged calls again, in this order. It cannot reproduce what the log did not see: work inside functions that made no logged call, values computed between calls, and remote or obfuscated code (only its size and sha256); a function's body shows its logged runs where it was handed over.

print("Original:", "hi") -- L34
print("Key:", "rove") -- L35
print("Encrypted:", "1a06") -- L36
print("Decrypted:", "hi") -- L37
print("Success:", true) -- L38

-- ===== leaks / checks / executor api =====
-- What leaves your computer (plain): Nothing of yours was seen leaving: no account value, cookie, hardware id, clipboard or file text went to a web address, a socket, a remote, the clipboard or a file.
-- Why it ended (a guess from the log): stopped
-- Its functions: 3 with logged work (busiest: (the script's main chunk) x1, toHex x1, encrypt x1)
--
-- ===== summary =====
-- Quiet calls (counted, not shown): table.concat x3, string.format x2
-- Repeated reads folded: 2
-- End of log: stopped after 13 ms.
