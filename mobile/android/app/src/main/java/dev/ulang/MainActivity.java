package dev.ulang;

import android.app.Activity;
import android.os.Bundle;
import android.view.Gravity;
import android.widget.TextView;

import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

public class MainActivity extends Activity {
    static {
        System.loadLibrary("uapp");
    }

    private final ExecutorService executor = Executors.newSingleThreadExecutor();
    private TextView statusView;

    public native int nativeStart();

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);

        statusView = new TextView(this);
        statusView.setGravity(Gravity.CENTER);
        statusView.setTextSize(18f);
        statusView.setPadding(32, 32, 32, 32);
        statusView.setText(getString(R.string.status_running));
        setContentView(statusView);

        executor.execute(() -> {
            String text;
            try {
                int exitCode = nativeStart();
                text = getString(R.string.status_finished, exitCode);
            } catch (Throwable t) {
                text = getString(R.string.status_error, t.getMessage());
            }
            final String resultText = text;

            runOnUiThread(() -> {
                if (!isFinishing() && !isDestroyed() && statusView != null) {
                    statusView.setText(resultText);
                }
            });
        });
    }

    @Override
    protected void onDestroy() {
        executor.shutdown();
        super.onDestroy();
    }
}
