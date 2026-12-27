# Source in an empty private scratch directory, with abi set to the SDK path.
# Every driver and VFX symbol resolved by the SDK comes from this one image.
runtime=$scratch/runtime
mkdir -p runtime/{nvvfx/libs,nvidia_vfx.libs}
cc -std=c11 -Wall -Wextra -Werror -pedantic -fPIC -shared \
    "$abi/src/hdr/fixture.c" -o fixture.so
ln -s "$scratch/fixture.so" runtime/libcuda.so.1
ln -s "$scratch/fixture.so" runtime/nvidia_vfx.libs/libcudart-256e6409.so.12.9.79
for name in libnppc.so.12 libnppial.so.12 libnppicc.so.12 libnppidei.so.12 \
    libnppig.so.12 libcudnn.so.9 libNVCVImage.so libnvngxruntime.so \
    libVideoFXLocal.so libVideoFX.so libnvVFXTrueHDR.so libnvidia-ngx-truehdr.so.1.2.3; do
    ln -s "$scratch/fixture.so" "runtime/nvvfx/libs/$name"
done
