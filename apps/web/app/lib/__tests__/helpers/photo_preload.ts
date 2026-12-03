import { loadPhotoModule } from '../../photo_details'
import { photoWasm } from './photo'

// A file that is attached goes through the photo details reader, so every test file starts
// with it loaded.
await loadPhotoModule(photoWasm)
