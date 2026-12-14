# Local Android archive · Windows packaging

Yinuo Xu · 2026-12-14

[Android workflow](https://github.com/NoGod3524/EXReader/actions/runs/49222662975/job/151427651027) on PR #299, head dca7a561b368e64ffd7dc57985a217b3eff09d25. Compare the unchanged C and JNI paths against c82d84150d04888b2c7b07f9a26be5c3051587a8. The workflow builds the PR checkout on ubuntu-22.04 with the runner's latest installed Android NDK, Release, arm64-v8a, API 24 and tests disabled. Exact remote compiler version and CPU are NOT VERIFIED. No Android device was used.

[Original artifact](https://github.com/NoGod3524/EXReader/actions/runs/49222662975/artifacts/16721896253) EXReader-C-Android-arm64 ZIP digest 61e31195f514565dd8dd3d4ead94a78de009153897e7aba41a2bd7154745791c was checked before extraction. To reproduce on Windows with JDK 21.0.13 and Python 3.14.7, extract the SDK to $sdk and set $out to an empty test directory.

```powershell
python -B tools/abi/package_android.py --sdk $sdk --abi arm64-v8a --output "$out/exreader-arm64-v8a.aar"
Get-FileHash "$out/exreader-arm64-v8a.aar"
python -m zipfile -e "$out/exreader-arm64-v8a.aar" "$out/unpacked"
javac -encoding UTF-8 -cp "$out/unpacked/classes.jar" -d "$out/classes" bindings/jni/Smoke.java
```

| File | SHA-256 |
|---|---|
| exreader-arm64-v8a.aar, 4,761,721 bytes | b1f01bda0c0aa00ac9cbdc3ffc937ff9338455d207fc65b623af82ff37c91b6f |
| libexreader.so | e4a8690485bfc231a13ee8f90b47fdea4b55705c9775f6c5f49142176c0a5578 |
| libexreader_jni.so | 0248319cf74d8c5202fa9db3d2556ce92af4152698087e15fe9a91c4eeda8387 |

Packaging originally failed when javac received an absolute source path containing Chinese characters. At 56ba7334dd47110b1d4922e5ebed9bbfae473f2d the relative Java sources, explicit UTF-8 encoding and repository working directory produced identical bytes to the original packager in an ASCII checkout. Both checks used the same SDK. ZIP integrity, machine type, 396 required core exports, bundled license tree, 32 classes including Pdf and exact native library bytes were inspected. The packager targets Java 8. The existing Smoke.java uses var and failed when separately compiled with --release 8. Compiling that consumer on JDK 21 and running it against the archive's classes and the Windows desktop JNI library passed. This verifies a Java surface, without running Android native code. No Maven upload, emulator, physical APK install, battery or frame measurements.
