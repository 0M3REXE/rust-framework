<?php

// ValidationValidatorTest::testFailingOnce and Validator::shouldStopValidating.
require __DIR__.'/../../../inspiration/laravel-skeleton/vendor/autoload.php';
$loader = new Illuminate\Translation\ArrayLoader;
$loader->addMessages('en', 'validation', require __DIR__.'/../../../inspiration/laravel-framework/src/Illuminate/Translation/lang/en/validation.php');
$factory = new Illuminate\Validation\Factory(new Illuminate\Translation\Translator($loader, 'en'));
$cases = [];
foreach (['bail|string|max:2|confirmed', 'string|bail|max:2|confirmed', 'string|max:2|confirmed|bail', 'string|max:2|confirmed'] as $rules) {
    foreach ([['value' => false], ['value' => 'long'], ['value' => 'ok', 'value_confirmation' => 'ok']] as $input) {
        $cases[] = ['scalar '.$rules.' '.json_encode($input), ['value' => $rules], $input];
    }
}
$cases[] = ['missing ordinary', ['value' => 'bail|string|max:2'], []];
$cases[] = ['required nullable', ['value' => 'nullable|required|string|max:2|bail'], ['value' => null]];
$cases[] = ['nullable null', ['value' => 'nullable|string|max:2|bail'], ['value' => null]];
$cases[] = ['independent fields', ['value' => 'string|max:2|confirmed|bail', 'other' => 'required'], ['value' => 'long']];
$cases[] = ['sparse entries', ['tags' => 'array', 'tags.*' => 'required|string|max:2|bail'], ['tags' => [7 => false, 2 => 'long', 9 => 'ok']]];
$fixtures = [];
foreach ($cases as [$name, $rules, $input]) {
    $validator = $factory->make($input, $rules);
    $fixtures[] = compact('name', 'rules') + ['input' => (object) $input, 'errors' => (object) $validator->errors()->messages()];
}
file_put_contents(__DIR__.'/validation-bail.json', json_encode($fixtures, JSON_PRETTY_PRINT | JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES)."\n");
