# Исключение удалённых строк из выгрузки

Строки, помеченные как удалённые до начала выгрузки, исключаются. Записи, удалённые во время выгрузки, учитываются согласно исходному снимку.

Implementation record: `ExcludeDeletedExportRows` in `src/export/exclude_deleted_rows.rs`.
