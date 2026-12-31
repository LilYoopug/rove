-- vm51 ib2-shaped sample (Rove env logger corpus, generated from a corpus script)
local Byte, Char, Sub, Concat, Select, Setmetatable, Next, ToNumber = string.byte, string.char, string.sub, table.concat, select, setmetatable, next, tonumber
local Unpack = unpack or table.unpack
local function Pack(...) return {n = Select('#', ...), ...} end
local function BXor(A, B) local R, P = 0, 1 while A > 0 or B > 0 do local X, Y = A % 2, B % 2 if X ~= Y then R = R + P end A, B, P = (A - X) / 2, (B - Y) / 2, P * 2 end return R end
local ByteString = "\214\220\193\194\243\250\0\22\13\22\28\38\45\110\103\86\40\41\49\35\97\105\100\116\125\135\143\145\156\160\174\173\181\191\199\203\241\219\227\231\237\245\237\0\9\17\29\28\72\72\67\56\64\93\83\84\92\102\104\117\122\144\139\140\150\152\167\255\211\219\195\197\194\215\223\225\239\246\159\154\114\106\113\117\84\57\51\52\60\70\78\80\94\110\107\108\116\126\134\142\158\213\207\198\202\208\206\144\190\176\191\186\212\204\246\248\0\11\23\22\29\101\32\49\57\67\77\72\49\56\16\12\23\23\246\151\141\150\158\160\168\178\188\191\197\206\214\222\238\165\159\150\154\96\126\64\110\64\79\74\4\63\72\73\81\91\101\98\30\7\21\237\254\143\154\156\162\168\160\247\134\150\224\230\254\150\152\146\157\100\57\47\102\124\93\71\93\88\36\87\77\86\94\96\110\114\122\115\132\142\150\158\168\197\223\214\218\182\184\161\179\143\143\227\244\254\0\14\22\126\65\74\75\21\63\64\78\82\92\90\97\37\0\15\242\206\245\227\128\167\175\187\191\228\160\187\162\173\151\209\221\214\101\127\111\120\108\79\79\31\91\80\43\98\56\52\3\13\21\5\83\246\248\242\253\196\154\129\218\200\165\219\209\218\228\228\232\246\252\19\9\18\26\28\38\46\48\55\64\74\84\82\91\21\30\26\20\245\150\141\149\155\161\190\254\253\159\247\250\245\175\151\139\150\157\205\38\127\113\111\87\91\94\82\90\73\78\80\82\100\108\27\15\13\225\168\144\154\170\164\172\165\191\192\192\210\218\220\230\253\247\248\10\10\16\20\30\53\47\48\62\66\72\76\84\90\101\104\52\117\130\132\140\144\153\211\216\216\214\203\216\207\215\223\231\253\188\179\161\53\57\51\105\85\73\72\83\15\100\59\51\32\12\8\15\17\108\128\137\147\155\155\165\175\189\185\193\201\211\211\215\231\239\243\249\3\10\14\22\2\40\41\49\59\69\75\61\48\40\14\15\5\25\11\231\239\248\254\139\168\179\179\175\198\207\215\223\228\156\134\130\145\97\8\18\48\33\36\40\36\63\64\78\84\92\43\7\15\7\120\132\163\146\148\152\166\172\163\185\194\202\204\208\222\224\231\240\250\4\2\6\92\114\80\94\80\86\92\35\66\87\88\102\106\116\114\125\235\233\228\132\163\171\169\179\180\151\168\160\188\133\137\169\128\149\19\9\18\28\28\34\46\48\42\65\74\84\82\90\43\13\30\31\130\136\131\148\158\162\174\180\222\165\179\166\160\181\194\232\242\254\254\1\12\23\61\46\43\51\49\59\67\43\54\46\9\29\6\102\126\135\141\145\155\163\163\143\183\191\197\200\214\217\220\200\225\246\248\4\12\20\112\127\72\73\19\57\66\78\76\80\88\110\44\23\13\211\226\252\227\245\192\207\175\186\188\204\200\211\152\141\155\149\176\139\108\28\16\25\39\43\41\53\57\85\72\81\93\101\97\62\20\14\230\228\229\155\153\183\174\183\185\199\202\183\162\183\230\232\255\248\2\14\10\19\109\86\66\92\77\94\69\77\93\89\111\38\53\39\79\180\173\227\242\204\205\223\192\157\199\207\217\217\225\248\236\245\251\7\13\17\27\41\37\45\55\63\71\67\83\91\95\101\111\116\121\130\157\156\149\157\161\169\187\243\175\187\187\183\179\135\142\253\250\3\3\13\17\25\32\68\84\79\33\68\78\82\94\103\47\2\22\19\224\156\144\153\165\171\171\181\185\213\200\209\221\229\227\160\148\145\102\9\19\23\28\37\43\55\59\71\74\55\34\55\116\111\112\126\132\142\223\247\239\193\197\198\186\198\203\204\214\218\230\239\133\153\157\106\104\27\24\33\47\51\49\59\67\37\61\41\4\26\27\121\126\135\131\145\153\165\163\218\212\222\176\233\211\219\213\229\233\228\248\1\15\19\17\29\39\32\49\57\71\77\74\38\47\13\5\6\103\130\132\134\144\149\239\238\238\136\140\230\185\181\185\193\235\243\253\253\7\3\16\25\45\43\47\51\57\48\42\48\42\114\101\109\121\127\143\154\146\155\153\165\165\183\185\203\203\211\211\221\225\229\241\249\1\11\13\22"
local Pos, Key = 1, 214
local function gBits8() local V = BXor(Byte(ByteString, Pos, Pos), (Key + (Pos - 1) * 7) % 256); Pos = Pos + 1; return V end
local function gVar() local N, S = 0, 1 while true do local B = gBits8(); N = N + (B % 128) * S; S = S * 128 if B < 128 then return N end end end
local function gStr(N) local T = {} for I = 1, N do T[I] = Char(gBits8()) end return Concat(T) end
local function gVal()
 local T = gBits8()
 if T == 0 then return nil elseif T == 1 then return false elseif T == 2 then return true
 elseif T == 3 then local Z = gVar(); if Z % 2 == 0 then return Z / 2 else return -(Z + 1) / 2 end
 elseif T == 4 then return ToNumber(gStr(gVar())) elseif T == 5 then return gStr(gVar())
 elseif T == 6 then local L = {} for I = 1, gVar() do L[I] = gVal() end return L
 elseif T == 7 then return 1 / 0 elseif T == 8 then return -1 / 0 else return 0 / 0 end
end
local function Deserialize()
 local Params, IsVararg = gBits8(), gBits8()
 local Instr = {}
 for I = 1, gVar() do local Inst = {gVar()} for J = 1, gVar() do Inst[J + 1] = gVal() end Instr[I] = Inst end
 local Proto = {}
 for I = 1, gVar() do Proto[I] = Deserialize() end
 return {Instr, Proto, Params, IsVararg}
end
local Wrap
Wrap = function(Chunk, Upvalues, Env)
 local Instr, Proto, Params, IsVararg = Chunk[1], Chunk[2], Chunk[3], Chunk[4]
 return function(...)
  local VIP, Top = 1, -1
  local Vararg, Args, PCount = {}, Pack(...), Select('#', ...) - 1
  local Stk, Cells, Open = {}, {}, {}
  for Idx = 0, PCount do if Idx >= Params then Vararg[Idx - Params] = Args[Idx + 1] else Stk[Idx] = Args[Idx + 1] end end
  local Varargsz = PCount - Params + 1
  local Inst, Enum
  while true do
   Inst = Instr[VIP]; Enum = Inst[1]
   if Enum <= 17 then
    if Enum <= 9 then
     if Enum <= 0 then
      Stk[Inst[2]][Inst[3]] = Inst[4]
     else
      if Enum <= 7 then
       VIP = Inst[2]
      else
       local A = Inst[2]; local B = Inst[3]
       if B == 1 then do return end elseif B == 0 then do return Unpack(Stk, A, Top) end else do return Unpack(Stk, A, A + B - 2) end end
      end
     end
    else
     if Enum <= 15 then
      if Enum <= 12 then
       Stk[Inst[2]] = Env[Inst[3]]
      else
       Stk[Inst[2]] = Stk[Inst[3]][Inst[4]]
      end
     else
      if Enum <= 16 then
       local A = Inst[2]; local B = Inst[3]; local C = Inst[4]; local F = Stk[A]
       local Lim; if B == 0 then Lim = Top else Lim = A + B - 1 end
       if C == 1 then F(Unpack(Stk, A + 1, Lim))
       elseif C == 2 then Stk[A] = F(Unpack(Stk, A + 1, Lim))
       else local Res = Pack(F(Unpack(Stk, A + 1, Lim))); local N = Res.n
       if C == 0 then Top = A + N - 1 else N = C - 1 end
       for Idx = 1, N do Stk[A + Idx - 1] = Res[Idx] end end
      else
       Stk[Inst[2]][Inst[3]] = Stk[Inst[4]]
      end
     end
    end
   else
    if Enum <= 32 then
     if Enum <= 20 then
      if Enum <= 18 then
       Stk[Inst[2]] = #Stk[Inst[3]]
      else
       local NewProto = Proto[Inst[3]]; local Ups = Inst[4]; local Indexes = {}
       local NewUvals = Setmetatable({}, {__index = function(_, Key) local Val = Indexes[Key]; return Val[1][Val[2]] end,
         __newindex = function(_, Key, Value) local Val = Indexes[Key]; Val[1][Val[2]] = Value end})
       for Idx = 1, #Ups do local U = Ups[Idx]
         if U[1] == 1 then local Cell = Cells[U[2]]; if not Cell then Cell = {Stk, U[2]}; Cells[U[2]] = Cell; Open[Cell] = U[2] end; Indexes[Idx - 1] = Cell
         else Indexes[Idx - 1] = {Upvalues, U[2]} end end
       VIP = VIP + #Ups
       Stk[Inst[2]] = Wrap(NewProto, NewUvals, Env)
      end
     else
      if Enum <= 30 then
       Stk[Inst[2]] = Inst[3]
      else
       local A = Inst[2]; local B = Stk[Inst[3]]; Stk[A + 1] = B; Stk[A] = B[Inst[4]]
      end
     end
    else
     if Enum <= 35 then
      if Enum <= 33 then
       if (not Stk[Inst[2]]) == Inst[3] then VIP = VIP + 1 end
      else
       Stk[Inst[2]] = Stk[Inst[3]]
      end
     else
      if Enum <= 41 then
       Stk[Inst[2]] = {}
      else
       Stk[Inst[2]] = Upvalues[Inst[3]]
      end
     end
    end
   end
   VIP = VIP + 1
  end
 end
end
return Wrap(Deserialize(), {}, getfenv(0))(...)
