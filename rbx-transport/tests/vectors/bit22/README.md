# Capability bit 22 vectors (compressed connection messages)

Captured from a real Mac Roblox 0.751.0.7511587 client in Crossroads on
30 Dec 2026 (rolog net capture plus lldb on the post-compression send copy).

- `recv-ch1-NNN.wire` is an app-4 channel-1 message as the server sent it
  (`A9 | LEB128(len) | LZ4 block`); `.plain` is the same message decompressed.
  000 is the 0x93 flag list, 001 the 0x81 globals packet, the rest 0xd0
  replication batches.
- `clientsend-NNN.wire` is what the real client sent after its own compression;
  `.plain` the message before it. 003 is a 55 -> 55 byte (ratio 1.0) case.

Messages that carried an account name, a user id, another player's name or
avatar, or a job id were left out.
