# Lucide icons

The outline icons the window draws (DESIGN §2). `app/src/icons.rs` turns each SVG into path
data at run time, and QML strokes it in a theme colour, so one file serves light, dark and high
contrast.

- **Version:** Lucide 1.92.0, released 2026-12-15.
- **Source:** the release asset
  `https://github.com/lucide-icons/lucide/releases/download/1.92.0/lucide-icons-1.92.0.zip`,
  whose published digest
  `sha256:07e47b853f0cb9b729de0d872506543e30ff30b9cbb087d712f8d6c1e4d1e907` matched the
  download. The SVGs are copied from it unchanged.
- **Licence:** ISC, with the parts that came from Feather under MIT (`LICENSE`, from
  `https://raw.githubusercontent.com/lucide-icons/lucide/1.92.0/LICENSE`); both are compatible
  with GPL-3.0-or-later.

| File | Used for | SHA-256 |
| --- | --- | --- |
| `arrow-down.svg` | a file that was downloaded | `2b641c7a59d39450edfed72067fcc9940a1a316a737346af23b4b9103c0689f2` |
| `arrow-left.svg` | the way back from a page | `c5f4b88076108eb1a0d95336e1aa7e7bb1419a3a92af96f6247d88cd3456f933` |
| `arrow-up.svg` | a file that was uploaded | `8c22c25874c80bb062bef985d207d8f1d4a4d7847237d0a8cf720a3235968518` |
| `check.svg` | the chosen row of a list to choose from | `7f33acc9a77a61659531044525fc008edebe215bf4dcf1c789c8674ad3277db0` |
| `chevron-right.svg` | an expander's chevron, a combo box's (turned) | `2758143d7b2434e4aa7307dfd34405c87909ff4052f21b5f3f40d45224b4f19b` |
| `circle-exclamation-point.svg` | a problem on this computer, a full OneDrive (Lucide's alias: `circle-alert`) | `ce3e98b7a03b78c0071131df42466e4e1ff5187fccad30e739ec9ce951cf685a` |
| `clock.svg` | Microsoft asked to wait | `e9d3e3acf4d1c280fcf8092293439dc0a4756a908ceb859de144b12451cd1cb9` |
| `cloud.svg` | an account that doesn't sync yet | `dbc7ed03240659b66d88b7a54c46bca564f432b165c91f934adfdd0b3a9eef11` |
| `cloud-check.svg` | the account is already added | `9c4a27648d72679fabc4c7d96337151620a36dfad4e439011030cf25d8e2ecbb` |
| `cloud-exclamation-point.svg` | the daemon runs but isn't answering | `54a81ea9367c151bb1bb572879988048ffff5f072feee467da54bde97117ef2a` |
| `cloud-off.svg` | the daemon stopped | `f1fa323fe513c96400971a5dac55823d88e41cc2c8cc9219c3ca4c62d46ebe62` |
| `copy.svg` | copying the redirect address | `ea80e566c7a12628a447cb53179b19aea4f60b9143e2becd0d0f20bf260e5718` |
| `eye.svg` | showing a client secret that is typed | `5bf90197dd7629cad64a2e48d1186a71559deb6121207d10e3dc5b19ebaffdcf` |
| `eye-off.svg` | hiding it again | `93c18877be6efe819cb942a2345717b5dcd279e55878ed12cbad15181bfac557` |
| `file.svg` | something moved, or of a kind the window does not know, in the activity list | `499039795d7412d67664ff79d2eb6b7412e746b24c18c8fd8aba383c24ddada0` |
| `files.svg` | a file kept twice | `97adf06fc0511e7a40be93ecda04466ed196718ab4a5e3a62b1148cc49697775` |
| `folder.svg` | a folder: added, to be checked, shown in the file manager | `f0d92b94b797a8ab7d4c4ae33c3236c47f64068351b4e14bdb5014ee42898a39` |
| `folder-x.svg` | a sync folder that can't be used | `aa28f65bee85fbe8fb44cd46b8674c8b14b637bce9f518d647f2936c7c2faceb` |
| `hard-drive.svg` | the disk of the sync folder | `324363c40f54e4ca843de0ad1d023b063b70a26a83bb2e0a9e9f4aad9af37378` |
| `info.svg` | About Asya Drive in the main menu | `bc977a64eb96f3e9c1041ffd09a3fceb70e3e65c02b571f76064062ed31f3cb9` |
| `keyboard.svg` | the keyboard shortcuts in the main menu | `f509925ca81964ed06251ad4702e989bb81a566ffc74d15c2226b4f07ded67be` |
| `key-round.svg` | the password store and its keyrings | `f8cdea843754ed360e36b04bf6aa2c2b3610935dd39ffc685a36c4d0a05be248` |
| `layout-grid.svg` | a SharePoint library, a site | `b8903f61d09b1d75e55c71158277d26570962f69c2099446a251871e0a2d6678` |
| `log-in.svg` | signed out, signing in | `80c1d2a429824e86166775e3f81e84bd9e5630ed5da85d209eb87d91ccd3e936` |
| `menu.svg` | the main menu | `af6491988ac1ba30dc5414f485bc48713e957e1edb0fbef4a0dd8691c3c21598` |
| `minus.svg` | the dash of a box that is partly checked | `a0c743ab6dbf545d8a6e19ef3874f48ede686ce68d25e231bd81f540d97b1f19` |
| `notebook.svg` | a OneNote notebook among the folders | `03c9f3fa8ead15c1f64c7dd4269d4c0376d1e88f7c534acbbb716f2995942821` |
| `panel-left.svg` | showing and hiding the sidebar | `029f67b9e3eeb7ddf7c7c499b174c50388725e8ea50d4ea59ed7dbaf8d61cb82` |
| `pause.svg` | syncing is paused | `f122ec4ea7f5693a0b1baafa9c708b53980dc87b4aacb297c6e6f71c1a4c115c` |
| `plus.svg` | Add account | `7f6af73bf1ff6c4bca3f18351c8d1bdec6749c0c2530c4de5da85d520c21df17` |
| `refresh-cw.svg` | syncing, a file that was updated | `2e10dd403c85a24f163d59fc6151aa21147fe9402e1305dfc8979208caee8944` |
| `search.svg` | finding a site | `283d371c2e433817bb9c0c8310caa6c77fa4177c0f4f1168d9c83b97af7389dc` |
| `settings.svg` | Settings | `0ae27fd0f81999229e3127ac96c5b32edfea448e291d509e76212b917551d66b` |
| `shield-exclamation-point.svg` | the daemon's name has an owner that failed the owner check, an organisation or a client ID refused (Lucide's alias: `shield-alert`) | `803008bc82bc53984204730f0bfc1ef5b20c8a7c588b9779948c691e03158c5c` |
| `trash.svg` | something moved to the trash (Lucide's alias: `trash-2`) | `27299f69ad7c6272be64b1b8e2d48cbd6dcf0ef0d4f92827a1affa945c91700e` |
| `triangle-exclamation-point.svg` | a warning, an almost full OneDrive (Lucide's alias: `triangle-alert`) | `4866f38b8560d410f21e3226413e0b77997b6dfbb6931fadfe0a0d5aef9ffeb4` |
| `unplug.svg` | no session bus | `469819bc5dbdb54f9c1ccc06415f45c73b995b567016f07fb560af1eeeb0cf2e` |
| `users.svg` | a shared folder among the folders | `eeed488a1ec95ba730dd69996536fb65061d6ea273afb2429ae47e65eebf401c` |
| `x.svg` | taking something off a list, stopping a download | `4a9cdab38fbb96162e7dace28e33f4ca0e49d8963a6162abc3d4691b7d675117` |
| `LICENSE` | | `b495047bd93a9b06913511076f504daba17d5bbeb3e0650f3bb53a4220329c57` |

`window-minimise.svg`, `window-maximise.svg`, `window-restore.svg` and `window-close.svg` are not
Lucide's. They are the signs of the window buttons, drawn for Asya Drive on the same grid and under its
own licence, because Lucide's fill their grid too differently to stand beside each other this small.

A new icon is added by copying its SVG from the same release, adding it to `ICONS` in
`app/src/icons.rs` and to this table.
