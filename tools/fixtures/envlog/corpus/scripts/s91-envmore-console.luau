-- envmore (31 Dec, E2 #28): past the console's cap a print is dropped and counted, never an error;
-- a very wide line is cut, and the lines around it are kept.
print("EM_01 before")
print(string.rep("y", 100000))
print("EM_02 after")
for i = 1, 6000 do print("E", i) end
