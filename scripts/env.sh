# 쓰는 법: . scripts/env.sh  — .sysroot 가 있으면 그 안의 라이브러리와 도구를 쓴다
_r=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/.sysroot
if [ -d "$_r/usr" ]; then
  _l=$_r/usr/lib/x86_64-linux-gnu
  export PKG_CONFIG_PATH=$_l/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}
  export LD_LIBRARY_PATH=$_l:$_l/blas:$_l/lapack:$_l/weston${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}
  export PATH=$_r/usr/bin:$PATH
fi
unset _r _l
