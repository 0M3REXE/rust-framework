<?php

// Run from the workspace with Herd's PHP. Laravel Classic supplies the expected
// messages; Omega calls its string-specific max rule `max_length`.
// Audited against ValidationValidatorTest's required, empty string, nullable,
// string, failed presence check, and max tests.
require __DIR__.'/../../../inspiration/laravel-skeleton/vendor/autoload.php';

$loader = new Illuminate\Translation\ArrayLoader;
$loader->addMessages('en', 'validation', require __DIR__.'/../../../inspiration/laravel-framework/src/Illuminate/Translation/lang/en/validation.php');
$factory = new Illuminate\Validation\Factory(new Illuminate\Translation\Translator($loader, 'en'));

$cases = [
    ['required missing', (object) [], 'required|string|max:2'],
    ['required null', ['value' => null], 'required|string|max:2'],
    ['required blank', ['value' => " \t\n\r\0\x0b"], 'required|string|max:2'],
    ['required empty array', ['value' => []], 'required|string|max:2'],
    ['required zero', ['value' => 0], 'required'],
    ['required false', ['value' => false], 'required'],
    ['required string zero', ['value' => '0'], 'required|string|max:2'],
    ['string missing', (object) [], 'string'],
    ['string blank', ['value' => ''], 'string'],
    ['string whitespace', ['value' => '  '], 'string'],
    ['string null', ['value' => null], 'string'],
    ['string number', ['value' => 123], 'string'],
    ['string boolean', ['value' => true], 'string'],
    ['string array', ['value' => ['x']], 'string'],
    ['nullable null', ['value' => null], 'nullable|string|max:2'],
    ['nullable required null', ['value' => null], 'nullable|required|string|max:2'],
    ['ascii boundary', ['value' => 'ab'], 'required|string|max:2'],
    ['ascii over limit', ['value' => 'abc'], 'required|string|max:2'],
    ['unicode boundary', ['value' => 'éé'], 'required|string|max:2'],
    ['unicode over limit', ['value' => 'ééé'], 'required|string|max:2'],
    ['emoji boundary', ['value' => '🙂🙂'], 'required|string|max:2'],
    ['combining characters', ['value' => "e\u{0301}"], 'required|string|max:2'],
    ['string empty array', ['value' => []], 'string'],
    ['string object', ['value' => ['key' => 'text']], 'string'],
    ['required nonempty array', ['value' => ['text']], 'required'],
    ['required nonempty object', ['value' => ['key' => 'text']], 'required'],
    ['required nonbreaking space', ['value' => "\u{00a0}"], 'required|string|max:2'],
    ['required form feed', ['value' => "\x0c"], 'required|string|max:2'],
    ['max skips missing', (object) [], 'max:2'],
    ['max skips blank', ['value' => '   '], 'max:2'],
    ['max numeric string boundary', ['value' => '20'], 'string|max:2'],
    ['max numeric string too long', ['value' => '2.001'], 'string|max:2'],
];

$fixtures = [];
foreach ($cases as [$name, $input, $rules]) {
    $validator = $factory->make((array) $input, ['value' => $rules]);
    $fixtures[] = ['name' => $name, 'input' => $input, 'rules' => $rules, 'errors' => (object) $validator->errors()->messages()];
}
file_put_contents(__DIR__.'/validation.json', json_encode($fixtures, JSON_PRETTY_PRINT | JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES)."\n");
