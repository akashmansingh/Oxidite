package org.oxidite.mobile.shared

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import org.oxidite.mobile.shared.theme.OxiditeTheme

// Root composable for the mobile client.
//
// M4 replaces the placeholder with the Pair Gateway onboarding flow and the
// terminal canvas; until then it verifies the theme pipeline end to end.
@Composable
fun OxiditeApp() {
    OxiditeTheme {
        Surface(
            modifier = Modifier.fillMaxSize(),
            color = MaterialTheme.colorScheme.background,
        ) {
            Box(contentAlignment = Alignment.Center) {
                Text(
                    text = "Oxidite",
                    color = MaterialTheme.colorScheme.primary,
                )
            }
        }
    }
}
