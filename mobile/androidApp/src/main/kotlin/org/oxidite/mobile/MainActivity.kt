package org.oxidite.mobile

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import org.oxidite.mobile.shared.OxiditeApp

// Hosts the Compose Multiplatform UI from the `shared` module.
//
// Keep this activity thin: all screens, state, and Rust bridge calls live in
// `shared` so a future iOS target reuses them.
class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        setContent { OxiditeApp() }
    }
}
