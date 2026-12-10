# ANET command-line wallet (Filipino)

Gumawa o mag-restore ng ANET wallet, tingnan ang balance at vesting, mag-sign ng transfer
offline at i-broadcast ito mula sa terminal. Walang mobile app, walang A Network account at
walang web service ng founders na humahawak ng iyong mga key. Kasama ang wallet sa node
binary (`anet-node`, `anet-private-mainnet`), kaya iisang verified download ang pang-node at
pang-wallet.

Tapat muna tayo sa isang limitasyon: nase-settle lang ang transfer kapag isinama na ito sa
block ng nag-iisang block producer ng network (`https://explorer.a-network.net`). Ang iyong
mga key, signature, ang balance na chine-check mo sa sarili mong follower node, at ang pag-
recover ng wallet mo ay hindi umaasa kaninuman, pero ang settlement ay umaasa pa rin sa
producer (section 11).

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

Kasama ang wallet commands sa ANET Core 0.7.0 pataas. Patakbuhin ang
`anet-node wallet --help` para malaman kung meron na ang sa iyo.

1. I-download ang `anet-core-<tag>-<platform>.tar.gz` at `SHA256SUMS` mula lang sa
   <https://github.com/A-Network-2026/anet-chain/releases>.
2. I-check ang download: `shasum -a 256 -c SHA256SUMS --ignore-missing` (macOS, Linux) o
   `Get-FileHash <file> -Algorithm SHA256` (Windows) at ikumpara sa `SHA256SUMS`.
3. I-extract. Ang binary ay `anet-private-mainnet` (`.exe` sa Windows). Ang mga node installer
   sa `packaging/` ay nag-i-install ng parehong binary bilang `anet-node`.

Puwede ring i-build mo mismo: `cargo build --release --locked`, at lalabas ang
`target/release/anet-private-mainnet`.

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
anet-cli balance ANET... --node http://127.0.0.1:9090     # sarili mong follower node
```

| Linya | Ibig sabihin |
|---|---|
| Total | Lahat ng ANET sa wallet (1 ANET = 100,000,000 ANTS) |
| Locked / Unlocked | Lumalabas kapag nire-report ng node (AIP-2, isang draft na hindi pa active): ang locked na ANET ay nagve-vest pa at mapupunta lang sa wallet na may 1,000 sessions. Sa ngayon "none reported" ang nakasulat |
| Spendable | Ang pinakamalaking isang transfer na puwede ngayon: total (o unlocked) bawas ang naka-queue na transfers at ang 0.00025 ANET na fee. 0 kapag hindi pa puwedeng magpadala ang wallet |
| Swap vesting | Gaano karami sa na-mine na ANET ang vested na para sa wANET swaps, DEX at bridge, at gaano karami ang hindi pa. Hindi apektado ang P2P transfers |
| Vesting from | Kailan nagsimula ang vesting schedule (unang mining activation) |
| Sessions | Mga natapos na mining session; sa ngayon kailangan ng 1,000 para makapagpadala o makatanggap ng transfer, maliban kung bridge-funded |
| Unlock | Paliwanag ng producer kung ano ang puwedeng gawin ng wallet |
| Next nonce | Ang nonce na dapat gamitin ng susunod na transfer (kailangan sa offline signing) |

Lahat ay nire-report ng producer. Ang follower node ay nagre-report lang ng mga balance na
siya mismo ang nag-verify (Total, Locked/Unlocked, Sessions); sa producer itanong ang vesting,
naka-queue na transfers at nonce.

## 6. Magpadala

```bash
anet-cli send --from alice --to ANET... --amount 1.5
anet-cli send --from alice --to bob --ants 2500000 --memo "invoice 42"
```

Chine-check ng `send` na nasa chain na pinagsa-sign-an mo ang node (`--chain-id`, mainnet ang
default), binabasa ang fee rule, ang balance at ang next nonce, saka ipinapakita nang eksakto
ang isa-sign: sender, recipient, amount, fee, total, nonce, chain id, memo at node. Kapag
nag-confirm ka at nag-type ng password, saka lang ito magsa-sign sa computer mo, iche-check ang
signature gamit ang sariling verifier ng node, at ibo-broadcast. Ipi-print nito ang
transaction hash.

Bago i-broadcast, sine-save ang signed transfer sa wallet directory (`sent/HASH.json`). Kapag
hindi sumagot ang node, nag-timeout, o server error ang sagot, hindi alam ang resulta: baka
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
- Sa ngayon, tinatanggap lang ng producer ang transfer kapag parehong may 1,000 sessions ang
  sender at recipient (o bridge-funded sila); puwedeng baguhin ito ng AIP-2.
- Ang `--to` ay puwedeng address o isa sa mga pangalan ng wallet o watch-only mo.
- Walang checksum ang ANET address: i-paste ito, ikumpara ang unang at huling mga character sa
  recipient, at magpadala muna ng maliit na halaga.
- Public ang memo at kasama ito sa signature.

I-check ang settlement gamit ang `anet-cli tx status HASH --from alice`: "queued" hanggang
maisama ng producer sa susunod na block, tapos "confirmed in block N". Idagdag ang
`--node http://127.0.0.1:9090` para makita itong confirmed ng sarili mong follower (hinahanap
nito sa huling 1,024 blocks; puwedeng baguhin gamit ang `--blocks`).

## 7. Mag-sign offline (cold wallet)

Hindi kailangan ng network ang computer na may hawak ng mga key:

1. Online, alamin ang next nonce: `anet-cli balance alice` (puwede rin ang watch-only na
   pangalan o ang address) at basahin ang "Next nonce".
2. Offline: `anet-cli tx sign --from alice --to ANET... --amount 2 --nonce 7 --out transfer.json`.
   Ipapakita nito ang summary, hihingi ng kumpirmasyon at password, at isusulat ang signed
   transfer. Default ang fee na 25,000 ANTS (`--fee` para palitan) at mainnet ang chain id.
   Kapag walang `--out`, sa stdout lalabas ang JSON.
3. Dalhin ang `transfer.json` sa kahit anong online na computer at patakbuhin ang
   `anet-cli tx broadcast transfer.json`. Iche-check nito ang file, ipapakita ang summary at
   magtatanong bago magpadala.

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
| `--node URL` | `ANET_NODE` | `https://explorer.a-network.net` (ang producer) |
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
- Hindi nakikita ng mga node ang mga key mo at hindi sila makakapag-sign para sa iyo, pero
  puwedeng mali ang i-report na balance o nonce ng isang node. I-check ang mahahalagang balance
  sa sarili mong follower node (`docs/NODE_OPERATOR_GUIDE.md`) at ikumpara sa producer.

## 11. Mga limitasyon ngayon

- Kailangan ng settlement ang nag-iisang block producer. Bine-verify ng followers ang bawat
  block nang independent, pero hindi sila gumagawa ng block. Kapag down ang producer, itago ang
  signed transfer: hindi ito nag-e-expire at puwedeng i-broadcast mamaya.
- Sa producer galing ang nonce, ang naka-queue na transfers at ang pag-broadcast; verified na
  balance at blocks lang ang sine-serve ng followers.
- Walang lookup by transaction hash ang mga node: hinahanap ng `tx status` sa history ng sender
  sa producer at sa mga recent block sa kahit anong node.
- Ang 1,000-session rule para sa sender at recipient ngayon (draft pa ang AIP-2).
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
