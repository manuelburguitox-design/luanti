package dev.luanti.landroid;

import android.os.Build.VERSION;
import android.os.Build.VERSION_CODES;
import android.os.Bundle;
import android.view.View;
import android.view.WindowManager;

import androidx.appcompat.app.AppCompatActivity;
import androidx.core.view.WindowCompat;
import androidx.core.view.WindowInsetsCompat;
import androidx.core.view.WindowInsetsControllerCompat;

import com.google.androidgamesdk.GameActivity;

// Activity shell mínima (patrón del ejemplo known-good
// rust-mobile/rust-android-examples, agdk-winit-wgpu): GameActivity (AGDK)
// carga libmain.so (meta-data android.app.lib_name = "main" en el manifest)
// y entrega el ciclo de vida/entrada a android_main vía winit 0.30 con la
// feature android-game-activity. El paquete dev.luanti.landroid está
// documentado en el README del crate.
public class MainActivity extends GameActivity {

    static {
        // Carga la librería nativa del motor (crate landroid, [lib]
        // name = "main", crate-type = ["cdylib"]).
        System.loadLibrary("main");
    }

    private void hideSystemUI() {
        // Render detrás de cutouts/waterfalls (los insets serán no-cero).
        if (VERSION.SDK_INT >= VERSION_CODES.P) {
            getWindow().getAttributes().layoutInDisplayCutoutMode
                    = WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS;
        }
        // Desde API 30 esta es la forma recomendada de ocultar el system UI
        // (en vez de View.setSystemUiVisibility).
        View decorView = getWindow().getDecorView();
        WindowInsetsControllerCompat controller = new WindowInsetsControllerCompat(getWindow(),
                decorView);
        controller.hide(WindowInsetsCompat.Type.systemBars());
        controller.hide(WindowInsetsCompat.Type.displayCutout());
        controller.setSystemBarsBehavior(
                WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
    }

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        // false: la app renderiza detrás de las ventanas de system UI
        // (inmersiva; el swipe temporal las trae de vuelta — ver
        // hideSystemUI).
        WindowCompat.setDecorFitsSystemWindows(getWindow(), false);
        hideSystemUI();
        super.onCreate(savedInstanceState);
    }
}
