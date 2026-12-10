# Humanoid Rig Guide

Install [Humanoid-Rig-Guide.oxyaddon](Humanoid-Rig-Guide.oxyaddon) from
**Plugins > Install add-on…** in a Beta build with plugin API 8.

Select an upright A-pose or T-pose humanoid, then choose
**Plugins > Humanoid Rig Guide > Suggest humanoid guide**. This opens OxyPose
and uses its built-in fitter. Choose **Edit guide** to adjust the joints,
keep the guide, and select the original mesh again before choosing
**Bind mesh**. For a dense sculpt, start at a lower subdivision level.

The source package can be rebuilt with the bundled CLI.

```sh
oxybrush-cli addon pack examples/plugins/humanoid-guide/source examples/plugins/humanoid-guide/Humanoid-Rig-Guide.oxyaddon
```

[OxyPose workflow and fit limits](../../../docs/rfcs/0069-sculpt-pose-rigs.md#suggest-a-humanoid-guide)
