# OxyCharacter workspace add-on

The Character tab creates an editable base body in the open OxyBrush project.
It uses the same CC0 base body as the standalone OxyCharacter app.

1. Download [OxyCharacter.oxyaddon](OxyCharacter.oxyaddon?raw=true) and install it from **Plugins > Install add-on…**.
2. If you use another layout, choose **Plugins > OxyCharacter > Open workspace** to go straight to **Character**.
3. Set the height and horizontal offset, then click **Create body**.
4. Press **F** to frame the new piece. Switch to **Sculpt** to work on it.

Installing the add-on opens **Character** automatically in the Workspaces layout.

Creating a body takes one undo step. Removing the add-on in
**Settings > Plugins** removes its tab. Bodies you created remain in the
project. For morphs, rigs, and clothing, use the standalone OxyCharacter app.

## Build the package

Download these two files from the pinned MakeHuman asset directory.

- [base.obj](https://raw.githubusercontent.com/makehumancommunity/makehuman/a8bc2d54ff0ac92e78ff71431b1023eda42bf482/makehuman/data/3dobjs/base.obj)
- [LICENSE.ASSETS.md](https://raw.githubusercontent.com/makehumancommunity/makehuman/a8bc2d54ff0ac92e78ff71431b1023eda42bf482/makehuman/data/3dobjs/LICENSE.ASSETS.md)

From this directory, pass the local asset folder to Python 3.

```sh
python3 build.py --assets /path/to/assets OxyCharacter.oxyaddon
```

The builder validates both file hashes and packages the body-only mesh, license,
and asset credits. It uses the Python standard library and takes only local inputs.
