# ANET command-line wallet (Filipino)

Gumawa o mag-restore ng ANET wallet, tingnan ang balance at vesting, mag-sign ng transfer
offline at i-broadcast ito mula sa terminal. Walang mobile app, walang A Network account at
walang web service ng founders na humahawak ng iyong mga key. Kasama ang wallet sa node
binary (`anet-node`, `anet-private-mainnet`), kaya iisang verified download ang pang-node at
pang-wallet.

Patakbuhin muna ang node mo. Gumagana lang ang wallet sa pamamagitan ng sarili mong node
(ANET Core, section 1): bawat balance at confirmation na ipinapakita nito ay galing sa mga block
na ang node mo mismo ang nag-verify, hindi sa salita ng isang server. Hangga't hindi
**Verified** ang nakasulat sa dashboard ng node mo, tatanggi ang `balance`, `send` at `tx` at
sasabihin kung bakit (hindi tumatakbo, nagsi-sync pa, walang peer na tumugma, ibang chain).
Nakatala sa block ang bawat transfer, at iche-check din ng node mo ang block na iyon.

Isang tapat na limitasyon: nase-settle lang ang transfer kapag isinama na ito sa block ng
nag-iisang block producer ng network (`https://explorer.a-network.net`). Ang iyong mga key,
signature, verified na balance at ang pag-recover ng wallet mo ay hindi umaasa kaninuman, pero
ang settlement ay umaasa pa rin sa producer (section 11).

English version: `docs/CLI_WALLET.md`.

| Gagawin | Command |
|---|---|
| Gumawa | `anet-cli wallet new PANGALAN` |
| Mag-restore mula sa phrase o private key | `anet-cli wallet restore PANGALAN` |
| Mag-back up | `anet-cli wallet export PANGALAN --show-secret` |
| Listahan, address | `anet-cli wallet list`, `anet-cli wallet address PANGALAN` |
| Balance, locked/unlocked, vesting | `anet-cli balance PANGALAN-O-ADDRESS` |
| Magpadala | `anet-cli send --from PANGALAN --to ADDRESS --amount 1.5` |
| Mag-sign offline | `anet-cli tx sign --from PANGALAN --to ADDRESS --amount 1.5 --nonce N --out tx.json` |
| Mag-broadcast | `anet-cli tx broadcast tx.json` |
| Status ng transaction | `anet-cli tx status HASH --from PANGALAN-O-ADDRESS` |
| Watch-only | `anet-cli watch add PANGALAN ADDRESS`, `watch list`, `watch remove PANGALAN` |

## 1. Pag-install

Kasama ang wallet commands sa ANET Core 0.7.0 pataas; mula 0.8.3, gumagana lang ang mga ito
sa pamamagitan ng sarili mong node. Patakbuhin ang `anet-node wallet --help` para malaman kung
meron na ang sa iyo.

1. I-download ang `anet-core-<tag>-<platform>.tar.gz` at `SHA256SUMS` mula lang sa
   <https://github.com/A-Network-2026/anet-chain/releases>.
2. I-check ang download: `shasum -a 256 -c SHA256SUMS --ignore-missing` (macOS, Linux) o
   `Get-FileHash <file> -Algorithm SHA256` (Windows) at ikumpara sa `SHA256SUMS`.
3. I-extract. Ang binary ay `anet-private-mainnet` (`.exe` sa Windows). Ang mga node installer
   sa `packaging/` ay nag-i-install ng parehong binary bilang `anet-node`.

Puwede ring i-build mo mismo: `cargo build --release --locked`, at lalabas ang
`target/release/anet-private-mainnet`.

Simulan ang node mo: patakbuhin ang binary nang walang argument (o i-double-click). Bine-verify
nito ang buong chain mula sa unang block, ipinapakita ang dashboard sa
<http://127.0.0.1:9090/> at patuloy na sumusunod sa network habang tumatakbo. Hintaying
**Verified** ang nakasulat sa dashboard; ilang minuto ang unang sync. Sa
`http://127.0.0.1:9090` ito hinahanap ng wallet bilang default. Puwede rin ang node sa iba mong
computer, o ang sinimulan gamit ang `--follow-peer` (Termux, server): simulan ito na may
`--rpc-bind` at ibigay ang address nito gamit ang `--node` (`docs/NODE_OPERATOR_GUIDE.md`).

Optional na wallet-only na pangalan: kapag pinatakbo ang binary bilang `anet-cli`, wallet
commands lang ang lalabas at iyon lang ang nasa help.

```bash
cp anet-private-mainnet anet-cli                  # macOS, Linux, Termux; tapos ./anet-cli
ln -s "$(command -v anet-node)" anet-cli          # o i-link ang naka-install na node
copy anet-private-mainnet.exe anet-cli.exe        # Windows
```

`anet-cli` ang gamit sa mga halimbawa sa ibaba; pareho lang ang `anet-node wallet ...` at
`anet-private-mainnet wallet ...`.

Bakit subcommands ng node binary: isang download lang ang ive-verify at ia-update, at ang
wallet ay nagsa-sign gamit ang sariling transaction code ng node, kaya ang signature na gawa
ng wallet ay chine-check ng parehong code na tumatanggap dito. Walang nagbago sa node: gumagana
ang mga dating flag gaya ng dati, hindi puwedeng isabay ang wallet command sa mga ito, at ang
wallet commands ay hindi nagpapatakbo ng node at hindi nagbabasa ng `.env` ng node.

## 2. Gumawa ng wallet

```bash
anet-cli wallet new alice
```

Pipili ka ng password (naka-hidden ang pag-type, dalawang beses). Bibigyan ang wallet ng
bagong 12-word recovery phrase, kapareho ng uri na binibigay ng A Network app sa mga bagong
wallet, at ise-save itong encrypted sa `~/.anet/wallets/alice.json` (`%APPDATA%\ANET\wallets`
sa Windows). Ang pangalan ay puwedeng lowercase letters, numbers, `-` at `_`.

I-back up agad ang phrase (section 4). Hangga't hindi mo pa ito nagagawa, ang keystore file at
ang password nito lang ang daan papasok sa wallet.

## 3. Mag-restore ng wallet (independent recovery)

```bash
anet-cli wallet restore alice
```

I-type o i-paste ang 12-word recovery phrase o ang 64-character private key (naka-hidden ang
input). Sa computer mo mismo kinukuha ang wallet, sa eksaktong paraan ng A Network app, ng
ANET Wallet browser extension, ng website at ng mga SDK, kaya pareho ang lalabas na address:
walang app, login o server na kailangan para ma-recover ito. I-check ang address na ipi-print
bago ka umasa dito.

- Kapag naka-paste ang phrase sa ilang linya (halimbawa isang salita bawat linya), babasahin ito
  hanggang dulo: pagdudugtungin ng CLI ang mga linya gamit ang space at hihinto ito kapag buo na
  ang BIP-39 phrase o private key, o kapag may blangkong linya. Sa macOS at Linux, itinatapon
  ang anumang na-paste pagkatapos nito, kaya walang salita ng phrase ang mapupunta sa password
  prompt o sa shell history mo; sa Windows, i-paste ito sa iisang linya.
- Tinatanggihan ang iisang salita: walang recovery phrase na iisang salita lang, at madaling
  hulaan ang secret na iisang salita.

- Ang spaces at line breaks bago at pagkatapos ng phrase ay hindi binibilang, gaya sa lahat ng
  A Network wallet.
- Pero binibilang ang capital letters at sobrang spaces sa loob ng phrase: ang key ay SHA-256
  ng eksaktong text. Kapag nag-iba ang wallet dahil dito, ipapakita ng CLI ang dalawang
  address, "as typed" at "standard form" (lowercase, tig-iisang space), at tatanungin ka kung
  alin ang ire-restore. Kung hindi sigurado, i-check pareho gamit ang
  `anet-cli balance ADDRESS`. Sa scripts, pumili gamit ang `--as-typed` o `--standard`.
- May babala kapag hindi valid na BIP-39 phrase ang nilagay mo: ang mga lumang wallet ay
  gumamit ng ibang phrase at gumagana pa rin, pero ang 12-word phrase mula sa app na may typo
  ay magbubukas ng ibang wallet na walang laman.
- Puwedeng may `0x` sa unahan ng private key, at hindi mahalaga ang laki ng letra. Tinatanggihan
  ang key na hinati ng spaces o line breaks, dahil babasahin ito ng lahat ng wallet bilang
  phrase.
- Kapag hindi terminal ang stdin, ang secret ay ang unang linya nito at ang password ang
  kasunod na linya (maliban kung naka-set ang `ANET_WALLET_PASSWORD`), halimbawa
  `anet-cli wallet restore alice < secret.txt`. Huwag ilagay ang secret sa command line, dahil
  makikita ito sa shell history at sa listahan ng mga process.

## 4. Mag-back up

```bash
anet-cli wallet export alice --show-secret
```

Hihingi ito ng kumpirmasyon at ng password, saka ipi-print ang recovery phrase (o private key).
Isulat ito sa papel at itago offline. Kung sino ang may hawak nito ay may kontrol sa wallet sa
kahit anong computer, at walang makaka-reset o makakapalit nito, kahit ang A Network.

Ang keystore file (ipi-print ang path nito kapag ginawa ang wallet, default
`~/.anet/wallets/PANGALAN.json`) ay encrypted na backup din, pero kasama lang ang password
nito. Kapag nawala mo pareho ang phrase at ang keystore o ang password nito, wala na ang ANET.

Ipinapakita ng `anet-cli wallet list` ang mga pangalan at address; ang
`anet-cli wallet address alice` ay nagpi-print ng isang address.

## 5. Balance, locked ANET at vesting

```bash
anet-cli balance alice
anet-cli balance ANET... --node http://192.168.1.20:9090  # node mo sa ibang computer
```

| Linya | Ibig sabihin |
|---|---|
| Verified | Ang node mo at ang pinakahuling block na na-verify nito: galing dito ang mga linya hanggang Unlocked at ang Next unlock |
| Total | Lahat ng ANET sa wallet (1 ANET = 100,000,000 ANTS) |
| Locked / Unlocked | AIP-2, active mula block 48,000: puwedeng ipadala sa kahit anong address ang unlocked na ANET; ang locked na ANET ay nagve-vest pa at mapupunta lang sa wallet na may 1,000 sessions, dala ang mga unlock date nito. Hindi puwedeng i-swap, i-bridge o gamitin sa DEX ang locked na ANET |
| Spendable | Ang pinakamalaking isang transfer na puwede ngayon: unlocked bawas ang naka-queue na transfers at ang 0.00025 ANET na fee |
| Next unlock | Ang susunod na vesting installment na kinompyut ng node mo mula sa mga block, at kung kailan ito mag-u-unlock |
| Sessions | Mga natapos na mining session na nakatala sa chain |
| Unlock | Paliwanag ng producer kung ano ang puwedeng gawin ng wallet |
| Next nonce | Ang nonce na dapat gamitin ng susunod na transfer (kailangan sa offline signing) |

Sa producer galing ang naka-queue na transfers, ang next nonce at ang linyang Unlock, dahil wala
pang block na may hawak ng mga ito. Kapag hindi ito sumagot, lalabas pa rin ang mga verified na
linya.

## 6. Magpadala

```bash
anet-cli send --from alice --to ANET... --amount 1.5
anet-cli send --from alice --to bob --ants 2500000 --memo "invoice 42"
```

Chine-check ng `send` na Verified ang node mo sa chain na pinagsa-sign-an mo (`--chain-id`,
mainnet ang default) at nasa chain din na iyon ang producer. Ikinukumpara nito ang amount sa
balance na na-verify ng node mo, binabasa sa producer ang fee rule at ang next nonce, saka
ipinapakita nang eksakto ang isa-sign: sender, recipient, amount, fee, total, nonce, chain id,
memo at ang producer na padadalhan. Kapag
nag-confirm ka at nag-type ng password, saka lang ito magsa-sign sa computer mo, iche-check ang
signature gamit ang sariling verifier ng node, at ibo-broadcast. Ipi-print nito ang
transaction hash.

Bago i-broadcast, sine-save ang signed transfer sa wallet directory (`sent/HASH.json`). Kapag
hindi sumagot ang producer, nag-timeout, o server error ang sagot, hindi alam ang resulta: baka
na-queue na ito ng producer. I-check gamit ang `anet-cli tx status HASH --from alice` at kung
wala roon, i-send ulit ang parehong file gamit ang `anet-cli tx broadcast
~/.anet/wallets/sent/HASH.json`: dahil sa nonce nito, hindi ito kailanman mababayaran nang
dalawang beses. Huwag munang patakbuhin ulit ang `send` para sa parehong bayad hangga't hindi mo
alam, dahil pipirma iyon ng pangalawa at hiwalay na transfer. Kapag tinanggihan (halimbawa
"insufficient balance" o "stale nonce"), walang na-queue.

- Amount: ANET na hanggang 8 decimals (`--amount 1.5`) o buong ANTS (`--ants 150000000`).
  Tinatanggihan ang negative, sobra sa 8 decimals at sobrang laki; integer math lang ang gamit
  ng wallet.
- Fee: eksaktong 25,000 ANTS (0.00025 ANET) bawat transfer sa mainnet.
- Mula AIP-2 (block 48,000), puwedeng ipadala ang unlocked na ANET sa kahit anong valid na
  address at hindi kailangan ng session count ang sender; ang locked na ANET ay mapupunta lang
  sa wallet na may 1,000 sessions.
- Ang `--to` ay puwedeng address o isa sa mga pangalan ng wallet o watch-only mo.
- Walang checksum ang ANET address: i-paste ito, ikumpara ang unang at huling mga character sa
  recipient, at magpadala muna ng maliit na halaga.
- Public ang memo at kasama ito sa signature.

I-check ang settlement gamit ang `anet-cli tx status HASH --from alice`: "queued" hanggang
maisama ito ng producer sa block (ilang segundo lang), tapos "confirmed in block N, verified
by your node" kapag na-check na ng node mo ang block na iyon (bawat minuto ito humihingi ng
bagong block). Hinahanap nito sa huling 1,024 blocks na na-verify ng node mo;
puwedeng baguhin gamit ang `--blocks`.

## 7. Mag-sign offline (cold wallet)

Hindi kailangan ng network ang computer na may hawak ng mga key:

1. Online, alamin ang next nonce: `anet-cli balance alice` (puwede rin ang watch-only na
   pangalan o ang address) at basahin ang "Next nonce".
2. Offline: `anet-cli tx sign --from alice --to ANET... --amount 2 --nonce 7 --out transfer.json`.
   Ipapakita nito ang summary, hihingi ng kumpirmasyon at password, at isusulat ang signed
   transfer. Default ang fee na 25,000 ANTS (`--fee` para palitan) at mainnet ang chain id.
   Kapag walang `--out`, sa stdout lalabas ang JSON.
3. Dalhin ang `transfer.json` sa online na computer na nagpapatakbo ng node mo at patakbuhin
   ang `anet-cli tx broadcast transfer.json`. Iche-check nito ang file, ipapakita ang summary
   at magtatanong bago ipadala sa producer.

Walang secret sa signed transfer, pero hindi ito nag-e-expire: kahit sino na may hawak ng file
ay puwedeng mag-broadcast nito (pero sa recipient lang na pinili mo ito makakapagbayad). Para
i-cancel ang hindi pa na-broadcast, magpadala muna ng ibang transfer na may parehong nonce.
Walang masama kung ma-broadcast nang dalawang beses ang parehong file; tatanggihan ng producer
ang kopya (duplicate o stale nonce).

Kapareho ang format ng file sa mga SDK at sa `docs/EXCHANGE_INTEGRATION_KIT.md` section 5.

## 8. Watch-only na address

```bash
anet-cli watch add savings ANET...
anet-cli balance savings
anet-cli watch list
anet-cli watch remove savings
```

Walang key ang watch-only; hindi kailanman binubura ng `watch remove` ang wallet na may key.

## 9. Mga option

| Option | Environment | Default |
|---|---|---|
| `--node URL` | `ANET_NODE` | `http://127.0.0.1:9090`, ang sarili mong node (ANET Core) |
| `--producer URL` | `ANET_PRODUCER` | `https://explorer.a-network.net`: fee, next nonce, naka-queue na transfers, broadcast |
| `--chain-id ID` | wala | `anet-private-mainnet-1`; nakikita sa bawat kumpirmasyon |
| `--wallet-dir DIR` | `ANET_WALLET_DIR` | `~/.anet/wallets`, sa Windows `%APPDATA%\ANET\wallets` |
| `--yes` | wala | nagtatanong; nilalaktawan ng `--yes` ang kumpirmasyon sa scripts |
| password | `ANET_WALLET_PASSWORD` | naka-hidden na pag-type sa terminal, kung hindi ay ang susunod na linya ng stdin |

Para sa scripts at tests lang ang `ANET_WALLET_PASSWORD`: nababasa ng ibang program ng parehong
user ang environment.

## 10. Seguridad

- Ang recovery phrase o private key mo ay ang ANET mo mismo. Huwag itong ibigay kahit kanino,
  huwag i-type sa website, chat o form, at huwag ibigay sa sinumang humihingi, kahit nagpapakilala
  silang A Network support. Hindi kailanman hihingin ito ng A Network.
- Hindi kayang bawiin ng pag-sign in sa A Network app ang nanakaw na key. Kung sino ang may
  phrase mo ay puwedeng mag-sign ng transfer sa kahit anong computer, at walang password reset,
  app login o second factor na makakapigil dito. Kung sa tingin mo ay nalantad ang phrase mo,
  gumawa agad ng bagong wallet at ilipat doon ang lahat.
- Official releases lang ang gamitin, mula sa
  <https://github.com/A-Network-2026/anet-chain/releases>, i-check ang `SHA256SUMS`, o i-build
  mula sa source. Hindi pa code-signed ang mga binary.
- Keystore: naka-encrypt ang secret gamit ang AES-256-GCM, gamit ang key na galing sa password
  mo sa pamamagitan ng Argon2id (64 MiB, 3 passes); naka-authenticate kasama nito ang address,
  kaya hindi magbubukas ang binagong file. Ang mga file ay ginagawang ikaw lang ang
  makakabasa (`0600`, directory `0700`; sa Windows, ang sariling `%APPDATA%` folder ng user) at
  hindi kailanman ino-overwrite. Mahalaga ang malakas na password: ang nakakopya ng file ay
  puwedeng manghula ng password offline.
- Nagpi-print lang ng secret ang wallet sa `wallet export --show-secret`, at binubura nito ang
  secrets sa memory pagkatapos gamitin hangga't kaya ng Rust. Puwedeng matandaan ng terminal mo
  ang ipinakita: i-clear ang scrollback pagkatapos ng export.
- Hindi nakikita ng mga node ang mga key mo at hindi sila makakapag-sign para sa iyo. Sa sarili
  mong node lang galing ang balance at confirmation, at ito mismo ang nagche-check ng signature,
  link at rules ng bawat block, kaya hindi ka maipapakitaan ng server ng coins na wala sa chain.
  Ang kaya lang ng producer ay tumanggi o mag-antala ng transfer, o mag-report ng maling nonce,
  na magpapa-fail sa transfer at hindi kailanman magbabayad nang dalawang beses.

## 11. Mga limitasyon ngayon

- Kailangan ng settlement ang nag-iisang block producer. Bine-verify ng followers ang bawat
  block nang independent, pero hindi sila gumagawa ng block. Kapag down ang producer, itago ang
  signed transfer: hindi ito nag-e-expire at puwedeng i-broadcast mamaya.
- Sa producer galing ang nonce, ang naka-queue na transfers at ang pag-broadcast; verified na
  balance at blocks lang ang sine-serve ng node mo.
- Walang lookup by transaction hash ang mga node: hinahanap ng `tx status` sa mga recent block
  na na-verify ng node mo, tapos sa queue ng sender sa producer.
- Ang locked na ANET (AIP-2) ay mapupunta lang sa wallet na may 1,000 sessions.
- Isang key bawat wallet, walang hardware wallet, walang token, `.ant` name o DEX commands (nasa
  TypeScript SDK ang mga iyon), at hindi puwedeng `.ant` name ang `--to`.

## 12. Mga format at desisyon sa disenyo

**Recovery phrase.** Gumagawa ang `wallet new` ng 12-word BIP-39 English phrase mula sa 128
random bits, parehong format na ginagawa ng A Network backend (`bip39.generateMnemonic(128)`).
Ang ANET key ay SHA-256 ng text ng phrase, ang parehong paraan na gamit ng app, ng ANET Wallet
browser extension, ng website wallet at ng mga SDK. Mare-restore ang wallet gamit ang phrase sa
CLI na ito, sa browser extension at sa website wallet; ang A Network app ay nagbubukas lang ng
wallet ng account na naka-sign in, kaya hindi nito ma-import ang wallet na ginawa rito. Galing
ang word list sa `bip39` crate (rust-bitcoin, CC0); walang kinopyang word list sa repository na
ito.

**Keys at address.** Ang secret na 64 hex characters (puwedeng may `0x`) ay ang secp256k1
private key; kung iba, phrase ito at ang key ay SHA-256 ng UTF-8 text nito na tinanggalan ng
whitespace sa paligid. Ang address ay `ANET` + ang unang 36 uppercase hex characters ng
RIPEMD-160 ng compressed public key.

**Keystore** (`<pangalan>.json`, isa bawat wallet): JSON na may `type: "anet-keystore"`,
`version: 1`, `address`, `secret_kind` (`phrase` o `private_key`), `kdf` (Argon2id v1.3:
`m_cost_kib` 65536, `t_cost` 3, `p_cost` 1, 16-byte `salt`), `cipher` (AES-256-GCM: 12-byte
`nonce`, `ciphertext` na kasama ang GCM tag) at `created_at`. Ang associated data ay
`anet-keystore|1|<address>|<secret_kind>`. Pagbukas, kinukuha ng wallet ang address mula sa
na-decrypt na secret at tinatanggihan ang file kapag iba ito. Ang watch-only ay
`{"type": "anet-watch-only", "version": 1, "address": "ANET..."}`. Buong halimbawa: section 12
ng `docs/CLI_WALLET.md`.

**Transfers** ay sina-sign gamit ang sariling code ng node (`SignedTransactionRequest::sign` sa
`src/transaction.rs`) at chine-check gamit ang verifier na ginagamit ng node bago tanggapin
ang transfer, bago pa may maipadala.

## 13. Compatibility vectors

Chine-check ng Rust test na `addresses_match_the_app_browser_and_sdks` (`src/wallet.rs`) at ng
TypeScript SDK test (`sdk/typescript/test/sdk.test.ts`) ang mga fixed vector, halimbawa ang
`legal winner thank year wave sausage worth useful legal winner thank yellow` →
`ANETED62BE26BFE1EA104F57CBC2D0CAF5E647C7`, at kapag may capital na `L` →
`ANET2150DFCED29CF446CB8D480A1011BB50A7F7`. Kinompute ang mga inaasahang value gamit ang
wallet code ng website at extension (`assets/js/anet-wallet.js`, `AnetWallet.addressFromSecret`,
pinatakbo sa Node.js), ang TypeScript SDK at ang Python reference, at pare-pareho ang resulta.
Nasa section 13 ng `docs/CLI_WALLET.md` ang mga command para i-compute ulit.

Pinapatakbo ng devnet test na `scripts/devnet/cli-wallet-test.sh` ang buong flow sa lokal na
producer at follower: gumawa, mag-fund, mag-restore sa ibang wallet directory, magpadala,
i-verify ng follower ang settlement, mag-sign offline at mag-broadcast mula sa ibang
directory, at tanggihan ang duplicate, maling chain id at overdraft.

## 14. Suportahan ang A Network (optional)

Libre at open source ang ANET Core, at gumagana ang bawat feature nang walang bayad. Kung gusto
mong suportahan ang development nito, may dalawang optional na paraan, parehong sa Bitcoin:

| Gagawin | Command | Network |
|---|---|---|
| Ang mga option, at ang supporter status ng device na ito | `anet-cli support` | hindi |
| Mag-donate: official address, payment URI at QR code | `anet-cli support donate [--sats N \| --btc X]` | hindi |
| Maging lifetime supporter ($1, isang beses lang) | `anet-cli support become [--name PANGALAN] [--public]` | oo |
| Payment history ng device na ito; sine-save ang credential kapag na-issue na | `anet-cli support status [ID]` | oo |
| I-claim ang bayad na iba ang halaga | `anet-cli support claim ID TXID` | oo |
| I-restore ang supporter status sa ibang device | `anet-cli support restore FILE\|CODE` | hindi |

- Ang official donation address ay `bc1qyzdee7vhlcu87calyc4e00ez8l5gh2778tjvn7` (Bitcoin
  mainnet lang). Naka-compile ito sa ANET Core: ikumpara ito sa release notes at sa
  <https://a-network.net/fund/>. Tinatanggihan ng `become` ang payment request para sa ibang
  address.
- Pagkilala lang ang supporter status: walang advantage sa mining, validator, governance o
  ekonomiya. Boluntaryo ang donasyon, hindi ito nire-refund, at hindi ito bumibili ng ANET o ng
  anumang pribilehiyo. Ang nagpapadala ang nagbabayad ng Bitcoin network fee.
- Ang `become`, `status` at `claim` lang ang gumagamit ng payment service (`--api URL`,
  `ANET_SUPPORT_API`, default `https://api.a-network.net`); walang ibang bahagi ng node o
  wallet na umaasa rito.
- Offline vine-verify ang supporter credential gamit ang mga signing key na naka-compile sa ANET
  Core; tinatanggap ng `restore` ang credential file o ang `anet-supporter:...` code nito. Wala
  pa sa release na ito ang key ng payment service, kaya mave-verify lang ang credential kapag
  idinagdag na ito sa susunod na release.
- Nasa `<wallet-dir>/support/` ang data (mga request kasama ang access token nila,
  `supporter.json`), at ikaw lang ang makakabasa nito. Pagkatapos ng unang `wallet new` o
  `wallet restore` sa terminal, isang beses ipinapakita ang mga option na ito; walang itatanong.
- Transparency: <https://a-network.net/transparency/>. Specification: `docs/support/SPEC.md`.
