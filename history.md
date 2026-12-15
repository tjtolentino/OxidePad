## 2026-12-15 17:28:34 +08:00

- Enforced a single active native file dialog instance via `FileDialogGuard` and parented `rfd::AsyncFileDialog` for Open File.
- Improved Open File dialog startup responsiveness by moving off `background_executor` onto `rfd::AsyncFileDialog` (dedicated STA thread) and pre-warming both `CLSID_FileOpenDialog` and `CLSID_FileSaveDialog` along with System32 shell dialog DLLs (`comdlg32.dll`, `ExplorerFrame.dll`, `propsys.dll`).
- Added unit tests for single-instance dialog locking and Windows COM file dialog pre-warming.
