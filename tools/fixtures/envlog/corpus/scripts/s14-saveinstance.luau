-- Surface (saving): saveinstance writes a place file (file_write).
local ok, err = pcall(saveinstance, {FilePath = "corpus_save", Decompile = false, NilInstances = false, Timeout = 10})
print("saveinstance", ok, err)
