package io.github.alexsjones.narsil

import android.content.Context
import android.graphics.Bitmap
import android.graphics.ImageDecoder
import android.graphics.BitmapFactory
import android.net.Uri
import android.os.Build
import android.util.Base64
import io.github.alexsjones.narsil.core.Picture
import java.io.ByteArrayOutputStream
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/** As much as a model makes use of, and well under what narsil takes. */
private const val LONGEST = 1600

/** A photograph made small enough to send. What else is in the file, such as where it was taken, is left behind. */
suspend fun picture(context: Context, uri: Uri, name: String): Picture? = withContext(Dispatchers.IO) {
    runCatching {
        val bitmap = if (Build.VERSION.SDK_INT >= 28) {
            ImageDecoder.decodeBitmap(ImageDecoder.createSource(context.contentResolver, uri)) { decoder, info, _ ->
                val scale = LONGEST.toFloat() / maxOf(info.size.width, info.size.height)
                if (scale < 1) decoder.setTargetSize((info.size.width * scale).toInt().coerceAtLeast(1), (info.size.height * scale).toInt().coerceAtLeast(1))
                decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
            }
        } else {
            val whole = context.contentResolver.openInputStream(uri)!!.use(BitmapFactory::decodeStream)
            val scale = LONGEST.toFloat() / maxOf(whole.width, whole.height)
            if (scale < 1) Bitmap.createScaledBitmap(whole, (whole.width * scale).toInt().coerceAtLeast(1), (whole.height * scale).toInt().coerceAtLeast(1), true) else whole
        }
        val out = ByteArrayOutputStream()
        bitmap.compress(Bitmap.CompressFormat.JPEG, 85, out)
        Picture(name, Base64.encodeToString(out.toByteArray(), Base64.NO_WRAP))
    }.getOrNull()
}
