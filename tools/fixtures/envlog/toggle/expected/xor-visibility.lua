-- Rove env log: test.lua, sandbox, offline, network off (answered 200), 2026-12-31 05:40 UTC
do return end -- Rove: this file is a log; delete this line to run it
-- Script test.lua: 878 B, sha256 5ba038dda14f. 14 events, 1 thread, # ms, ended: stopped.
-- Flags: none
-- Read it top to bottom: each statement is something the script did, in order. "L12" is the line in the script, "!!" marks what to check, and remote code and bodies show as size + sha256.
-- Replaying it (delete the guard line) makes the logged calls again, in this order. It cannot reproduce what the log did not see: work inside functions that made no logged call, values computed between calls, and remote or obfuscated code (only its size and sha256); a function's body shows its logged runs where it was handed over.

print("Original:", "hi") -- L34
print("Key:", "rove") -- L35
print("Encrypted:", "1a06") -- L36
print("Decrypted:", "hi") -- L37
print("Success:", true) -- L38

-- ===== summary =====
-- Quiet calls (counted, not shown): table.concat x3, string.format x2
-- Repeated reads folded: 2
-- End of log: stopped after # ms.
